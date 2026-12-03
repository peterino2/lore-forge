//! Reads repositories from `loreserver` for the web UI, as the browsing user, and creates
//! them ([`Lore::create_repository`]).
//!
//! Every call carries a repository-scoped token that the issuer minted for the viewer
//! (`Issuer::browse_token`), so `loreserver` applies the same rule to a page view as to the
//! CLI. Facts this relies on, read in Lore's source at `6b12f00`:
//!
//! - public gRPC without a certificate is plaintext HTTP/2;
//! - partition-scoped calls need `authorization: Bearer <scoped token>` and the repository id
//!   as 16 raw bytes under both `lore-partition-bin` and `urc-repository-id-bin`;
//! - file content comes decoded from the HTTP endpoint at
//!   `/v1/repository/<id>/content/<hash>-<context>`, authorised by the same token;
//! - `ThinClientService.ContentDiff` is unimplemented, so file diffs are computed here.

use std::collections::HashMap;
use std::time::Duration;

use tokio_stream::StreamExt;
use tonic::Request;
use tonic::metadata::MetadataValue;
use tonic::transport::Channel;
use tonic::transport::ClientTlsConfig;
use tonic::transport::Endpoint;

use crate::proto::lore::model::v1 as model;
use crate::proto::lore::repository::v1 as repository;
use crate::proto::lore::revision::v1 as revision;
use crate::proto::lore::thin_client::v1 as thin;

/// A failed read.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error("the Lore server did not answer: {0}")]
    Unavailable(String),
    #[error("not found")]
    NotFound,
    #[error("the Lore server refused the read: {0}")]
    Refused(String),
    #[error("the Lore server answered with an error: {0}")]
    Other(String),
}

impl From<tonic::Status> for ReadError {
    fn from(status: tonic::Status) -> Self {
        use tonic::Code;
        match status.code() {
            Code::Unavailable | Code::DeadlineExceeded | Code::Cancelled => ReadError::Unavailable(status.message().to_owned()),
            // loreserver reports an unknown revision or path as a failed precondition.
            Code::NotFound | Code::FailedPrecondition => ReadError::NotFound,
            Code::PermissionDenied | Code::Unauthenticated => ReadError::Refused(status.message().to_owned()),
            code => ReadError::Other(format!("{code:?}: {}", status.message())),
        }
    }
}

impl From<reqwest::Error> for ReadError {
    fn from(error: reqwest::Error) -> Self {
        ReadError::Unavailable(error.to_string())
    }
}

/// Connections to one `loreserver`. Cheap to clone.
#[derive(Clone)]
pub struct Lore {
    channel: Channel,
    http: reqwest::Client,
    content_url: String,
}

impl Lore {
    /// `grpc_url` is the public gRPC endpoint (`http://host:41337`, or `https://` when it has a
    /// certificate), `content_url` the HTTP endpoint (`http://127.0.0.1:41339`). Nothing
    /// connects until the first read.
    pub fn new(grpc_url: &str, content_url: &str) -> Result<Self, String> {
        let mut endpoint = Endpoint::from_shared(grpc_url.to_owned()).map_err(|error| format!("{grpc_url}: {error}"))?;
        if endpoint.uri().scheme_str() == Some("https") {
            // The system's roots, or the file `SSL_CERT_FILE` names, as for Lore's own clients.
            endpoint = endpoint
                .tls_config(ClientTlsConfig::new().with_native_roots())
                .map_err(|error| format!("{grpc_url}: {error}"))?;
        }
        let channel = endpoint
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(30))
            .connect_lazy();
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| error.to_string())?;
        Ok(Lore { channel, http, content_url: content_url.trim_end_matches('/').to_owned() })
    }

    /// Creates repository `name` (`owner/repo`) with ID `id` and a default branch, as the
    /// user `token` names: a login token, as `lore repository create` sends. `loreserver`
    /// asks lore-forge's registry before it stores anything, forwarding the token, so the
    /// registry's namespace rules apply as they do to the CLI. Lore v0.14.0 sets the creator
    /// to the token's identity when none is given, and a retry with the same ID and name
    /// succeeds.
    pub async fn create_repository(&self, token: &str, id: [u8; 16], name: &str, default_branch: &str) -> Result<(), CreateError> {
        let mut request = Request::new(repository::RepositoryCreateRequest {
            id: id.to_vec(),
            name: name.to_owned(),
            description: String::new(),
            default_branch_id: crate::random_id().to_vec(),
            default_branch_name: default_branch.to_owned(),
            creator: None,
        });
        if let Ok(value) = format!("Bearer {token}").parse() {
            request.metadata_mut().insert("authorization", value);
        }
        let mut client = repository::repository_service_client::RepositoryServiceClient::new(self.channel.clone());
        client.repository_create(request).await?;
        Ok(())
    }

    /// Reads repository `repo_id` (32 hex digits) with `token`.
    pub fn repo(&self, repo_id: &str, token: String) -> Option<Repo> {
        let id: [u8; 16] = unhex(repo_id)?.try_into().ok()?;
        Some(Repo { lore: self.clone(), id, token })
    }
}

/// A failed [`Lore::create_repository`].
#[derive(Debug, thiserror::Error)]
pub enum CreateError {
    /// No answer, or one that leaves open whether the repository was made.
    #[error("the Lore server did not answer: {0}")]
    Unavailable(String),
    /// The name or ID is taken.
    #[error("{0}")]
    AlreadyExists(String),
    /// `loreserver` or the registry refused: the name, the namespace or the permission.
    #[error("{0}")]
    Refused(String),
    #[error("the Lore server answered with an error: {0}")]
    Other(String),
}

impl CreateError {
    /// Whether `loreserver` answered that it did not make the repository, rather than not
    /// answering clearly.
    pub fn is_definite(&self) -> bool {
        !matches!(self, CreateError::Unavailable(_))
    }
}

impl From<tonic::Status> for CreateError {
    fn from(status: tonic::Status) -> Self {
        use tonic::Code;
        let message = status.message().to_owned();
        match status.code() {
            Code::Unavailable | Code::DeadlineExceeded | Code::Cancelled | Code::Unknown => CreateError::Unavailable(message),
            Code::AlreadyExists => CreateError::AlreadyExists(message),
            // The registry's refusals, as loreserver passes them on: INVALID_ARGUMENT verbatim,
            // PERMISSION_DENIED as itself, NOT_FOUND as FAILED_PRECONDITION.
            Code::InvalidArgument | Code::PermissionDenied | Code::Unauthenticated | Code::FailedPrecondition | Code::NotFound => {
                CreateError::Refused(message)
            }
            code => CreateError::Other(format!("{code:?}: {message}")),
        }
    }
}

/// Where a read starts: a branch's tip, or a revision by signature.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum At {
    Tip(Vec<u8>),
    Revision(Vec<u8>),
}

#[derive(Clone, Debug)]
pub struct Branch {
    pub id: Vec<u8>,
    pub name: String,
    /// The tip's signature; all zeros for a branch with no revisions.
    pub latest: Vec<u8>,
    pub created_ms: u64,
}

impl Branch {
    pub fn is_empty(&self) -> bool {
        self.latest.iter().all(|byte| *byte == 0)
    }
}

/// One page of a branch's history, newest first, following first parents.
#[derive(Debug, Default)]
pub struct Page {
    /// Revision numbers and signatures.
    pub items: Vec<(u64, Vec<u8>)>,
    /// Where the next older page starts.
    pub older: Option<Vec<u8>>,
}

#[derive(Clone, Debug)]
pub struct Revision {
    pub signature: Vec<u8>,
    pub branch_id: Vec<u8>,
    pub number: u64,
    pub message: String,
    pub timestamp_ms: u64,
    /// User IDs, as lore-forge issued them.
    pub created_by: String,
    pub committed_by: String,
    /// First parent first; empty for the first revision.
    pub parents: Vec<Vec<u8>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Directory,
    File,
    Link,
}

impl From<i32> for Kind {
    fn from(value: i32) -> Self {
        match thin::NodeType::try_from(value) {
            Ok(thin::NodeType::Directory) => Kind::Directory,
            Ok(thin::NodeType::Link) => Kind::Link,
            _ => Kind::File,
        }
    }
}

/// A content address.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Address {
    pub hash: Vec<u8>,
    pub context: Vec<u8>,
}

impl Address {
    fn from_proto(address: Option<model::Address>) -> Option<Address> {
        address.filter(|a| !a.hash.is_empty() && a.hash.iter().any(|b| *b != 0)).map(|a| Address { hash: a.hash, context: a.context })
    }

    /// The `hash[-context]` form loreserver's HTTP routes take.
    pub fn path(&self) -> String {
        if self.context.is_empty() || self.context.iter().all(|b| *b == 0) {
            hex(&self.hash)
        } else {
            format!("{}-{}", hex(&self.hash), hex(&self.context))
        }
    }
}

#[derive(Clone, Debug)]
pub struct Entry {
    /// The full path from the repository root.
    pub path: String,
    pub kind: Kind,
    pub size: u64,
    pub address: Option<Address>,
    /// The revision that last changed it, when attribution was asked for.
    pub last: Option<Revision>,
    /// The entry lies in a linked repository, which this reader cannot open.
    pub linked: bool,
}

impl Entry {
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }
}

/// A directory listing.
#[derive(Debug)]
pub struct Tree {
    /// The revision listed.
    pub signature: Vec<u8>,
    pub entries: Vec<Entry>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Add,
    Delete,
    Modify,
    Move,
    Copy,
}

#[derive(Clone, Debug)]
pub struct Change {
    pub path: String,
    /// The old path of a move or copy.
    pub path_from: Option<String>,
    pub action: Action,
    pub kind: Kind,
    pub from: Option<Address>,
    pub to: Option<Address>,
    pub linked: bool,
}

/// File content, perhaps cut short.
#[derive(Debug)]
pub struct Content {
    pub bytes: Vec<u8>,
    /// The whole file's size.
    pub size: u64,
}

impl Content {
    pub fn truncated(&self) -> bool {
        (self.bytes.len() as u64) < self.size
    }
}

/// Reads from one repository as one user.
#[derive(Clone)]
pub struct Repo {
    lore: Lore,
    id: [u8; 16],
    token: String,
}

impl Repo {
    fn request<T>(&self, message: T) -> Request<T> {
        let mut request = Request::new(message);
        let metadata = request.metadata_mut();
        if let Ok(value) = format!("Bearer {}", self.token).parse() {
            metadata.insert("authorization", value);
        }
        metadata.insert_bin("lore-partition-bin", MetadataValue::from_bytes(&self.id));
        metadata.insert_bin("urc-repository-id-bin", MetadataValue::from_bytes(&self.id));
        request
    }

    fn revisions_client(&self) -> revision::revision_service_client::RevisionServiceClient<Channel> {
        revision::revision_service_client::RevisionServiceClient::new(self.lore.channel.clone())
    }

    fn thin_client(&self) -> thin::thin_client_service_client::ThinClientServiceClient<Channel> {
        thin::thin_client_service_client::ThinClientServiceClient::new(self.lore.channel.clone())
    }

    /// The repository's default branch, fixed when it was created.
    pub async fn default_branch(&self) -> Result<Option<Vec<u8>>, ReadError> {
        let mut client = repository::repository_service_client::RepositoryServiceClient::new(self.lore.channel.clone());
        let query = repository::repository_get_request::Query::Id(self.id.to_vec());
        let found = client.repository_get(self.request(repository::RepositoryGetRequest { query: Some(query) })).await?;
        Ok(found.into_inner().repository.map(|repo| repo.default_branch_id).filter(|id| !id.is_empty()))
    }

    /// Live branches, in the server's order.
    pub async fn branches(&self) -> Result<Vec<Branch>, ReadError> {
        let request = revision::BranchListRequest { creator: None, include_deleted: false };
        let mut stream = self.revisions_client().branch_list(self.request(request)).await?.into_inner();
        let mut branches = Vec::new();
        while let Some(item) = stream.next().await {
            if let Some(branch) = item?.branch.filter(|branch| !branch.deleted) {
                branches.push(Branch { id: branch.id, name: branch.name, latest: branch.latest, created_ms: branch.created });
            }
        }
        Ok(branches)
    }

    /// One page of history from `at`, newest first. Pages hold at most 100 revisions.
    pub async fn history(&self, at: &At) -> Result<Page, ReadError> {
        use revision::revision_list_request::Start;
        let start = match at {
            At::Tip(branch) => Start::Identifier(model::RevisionIdentifier { branch_id: branch.clone(), number: 0 }),
            At::Revision(signature) => Start::Signature(signature.clone()),
        };
        let page = self.revisions_client().revision_list(self.request(revision::RevisionListRequest { start: Some(start) })).await?.into_inner();
        let mut items: Vec<_> = page.items.into_iter().map(|item| (item.number, item.signature)).collect();
        items.sort_by_key(|item| std::cmp::Reverse(item.0));
        Ok(Page { items, older: page.signature_backward.filter(|s| s.iter().any(|b| *b != 0)) })
    }

    /// The full record of one revision.
    pub async fn revision(&self, at: &At) -> Result<Revision, ReadError> {
        use thin::revision_info_request::Query;
        let query = match at {
            At::Tip(branch) => Query::Identifier(model::RevisionIdentifier { branch_id: branch.clone(), number: 0 }),
            At::Revision(signature) => Query::Signature(signature.clone()),
        };
        let info = self.thin_client().revision_info(self.request(thin::RevisionInfoRequest { query: Some(query) })).await?.into_inner();
        info.revision.map(revision_from).ok_or(ReadError::NotFound)
    }

    /// The records of several revisions, in the order given, read a few at a time.
    pub async fn revisions(&self, signatures: &[Vec<u8>]) -> Result<Vec<Revision>, ReadError> {
        const AT_ONCE: usize = 16;
        let mut found = Vec::with_capacity(signatures.len());
        for chunk in signatures.chunks(AT_ONCE) {
            let mut tasks = tokio::task::JoinSet::new();
            for (i, signature) in chunk.iter().enumerate() {
                let repo = self.clone();
                let at = At::Revision(signature.clone());
                tasks.spawn(async move { (i, repo.revision(&at).await) });
            }
            let mut batch: Vec<Option<Revision>> = vec![None; chunk.len()];
            while let Some(done) = tasks.join_next().await {
                let (i, revision) = done.map_err(|error| ReadError::Other(error.to_string()))?;
                batch[i] = Some(revision?);
            }
            found.extend(batch.into_iter().flatten());
        }
        Ok(found)
    }

    /// The entries under `prefix` (no slashes at either end; empty for the root) at `at`,
    /// `depth` levels down (0 for all).
    pub async fn tree(&self, at: &At, prefix: &str, depth: u32, attribute: bool) -> Result<Tree, ReadError> {
        use thin::revision_tree_request::Query;
        use thin::revision_tree_response::Payload;
        let query = match at {
            At::Tip(branch) => Query::Identifier(model::RevisionIdentifier { branch_id: branch.clone(), number: 0 }),
            At::Revision(signature) => Query::Signature(signature.clone()),
        };
        let request = thin::RevisionTreeRequest {
            query: Some(query),
            path_prefix: (!prefix.is_empty()).then(|| prefix.to_owned()),
            max_depth: (depth > 0).then_some(depth),
            include_last_revision: attribute,
        };
        let mut stream = self.thin_client().revision_tree(self.request(request)).await?.into_inner();
        let mut signature = Vec::new();
        let mut revisions: HashMap<u32, Revision> = HashMap::new();
        let mut entries = Vec::new();
        while let Some(item) = stream.next().await {
            match item?.payload {
                Some(Payload::Header(header)) => signature = header.signature,
                Some(Payload::Revision(named)) => {
                    if let Some(revision) = named.revision {
                        revisions.insert(named.index, revision_from(revision));
                    }
                }
                Some(Payload::Node(node)) => entries.push(Entry {
                    path: join(prefix, &node.path),
                    kind: Kind::from(node.node_type),
                    size: node.size,
                    address: Address::from_proto(node.address),
                    last: (node.last_revision_index != 0).then(|| revisions.get(&node.last_revision_index).cloned()).flatten(),
                    linked: node.link_repository_index != 0,
                }),
                Some(Payload::Partition(_)) | None => {}
            }
        }
        Ok(Tree { signature, entries })
    }

    /// The files and links that changed from `from` to `to`. With no `from`, everything in `to`
    /// is an addition.
    pub async fn diff(&self, from: Option<&[u8]>, to: &[u8]) -> Result<Vec<Change>, ReadError> {
        use thin::revision_diff_request::QueryFrom;
        use thin::revision_diff_request::QueryTo;
        use thin::revision_diff_response::Payload;
        let Some(from) = from else {
            let tree = self.tree(&At::Revision(to.to_vec()), "", 0, false).await?;
            return Ok(tree
                .entries
                .into_iter()
                .filter(|entry| entry.kind != Kind::Directory)
                .map(|entry| Change { path: entry.path, path_from: None, action: Action::Add, kind: entry.kind, from: None, to: entry.address, linked: entry.linked })
                .collect());
        };
        let request = thin::RevisionDiffRequest {
            query_from: Some(QueryFrom::SignatureFrom(from.to_vec())),
            query_to: Some(QueryTo::SignatureTo(to.to_vec())),
            autoresolve: false,
        };
        let mut stream = self.thin_client().revision_diff(self.request(request)).await?.into_inner();
        let mut changes = Vec::new();
        while let Some(item) = stream.next().await {
            if let Some(Payload::Change(change)) = item?.payload {
                let action = match thin::Action::try_from(change.action) {
                    Ok(thin::Action::Add) => Action::Add,
                    Ok(thin::Action::Delete) => Action::Delete,
                    Ok(thin::Action::Move) => Action::Move,
                    Ok(thin::Action::Copy) => Action::Copy,
                    _ => Action::Modify,
                };
                changes.push(Change {
                    path: change.path.trim_start_matches('/').to_owned(),
                    path_from: (!change.path_from.is_empty() && change.path_from != change.path).then(|| change.path_from.trim_start_matches('/').to_owned()),
                    action,
                    kind: Kind::from(change.node_type),
                    from: Address::from_proto(change.content_from),
                    to: Address::from_proto(change.content_to),
                    linked: change.link_repository_index != 0,
                });
            }
        }
        // A directory's own entry adds nothing to the changes of the files in it.
        changes.retain(|change| change.kind != Kind::Directory);
        changes.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(changes)
    }

    /// Up to `limit` bytes of the file at `address`.
    pub async fn content(&self, address: &Address, limit: u64) -> Result<Content, ReadError> {
        let url = format!("{}/v1/repository/{}/content/{}", self.lore.content_url, hex(&self.id), address.path());
        let mut request = self.lore.http.get(url).bearer_auth(&self.token);
        if limit > 0 {
            request = request.header(reqwest::header::RANGE, format!("bytes=0-{}", limit - 1));
        }
        let response = request.send().await?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(ReadError::NotFound);
        }
        if status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
            // An empty file has no byte 0.
            return Ok(Content { bytes: Vec::new(), size: 0 });
        }
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            return Err(ReadError::Refused(status.to_string()));
        }
        if !status.is_success() {
            return Err(ReadError::Other(format!("content: {status}")));
        }
        // `Content-Range: bytes 0-99/1234` gives the whole size of a partial answer.
        let total = response
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.rsplit('/').next())
            .and_then(|total| total.parse::<u64>().ok());
        let bytes = response.bytes().await?.to_vec();
        let size = total.unwrap_or(bytes.len() as u64);
        Ok(Content { bytes, size })
    }
}

fn revision_from(revision: thin::Revision) -> Revision {
    let parents = [revision.parent_self, revision.parent_other]
        .into_iter()
        .flatten()
        .map(|parent| parent.signature)
        .filter(|signature| signature.iter().any(|byte| *byte != 0))
        .collect();
    let branch_id = revision.identifier.map(|id| id.branch_id).unwrap_or_default();
    Revision {
        signature: revision.signature,
        branch_id,
        number: revision.number,
        message: revision.commit_message,
        timestamp_ms: revision.timestamp,
        created_by: revision.created_by,
        committed_by: revision.committed_by,
        parents,
    }
}

/// `node_path` as a full path: the server may send paths relative to the prefix.
fn join(prefix: &str, node_path: &str) -> String {
    let path = node_path.trim_start_matches('/');
    if prefix.is_empty() || path == prefix || path.starts_with(&format!("{prefix}/")) {
        path.to_owned()
    } else {
        format!("{prefix}/{path}")
    }
}

/// Lowercase hex.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Decodes hex, or `None`.
pub fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trips() {
        assert_eq!(hex(&[0, 15, 255]), "000fff");
        assert_eq!(unhex("000fff"), Some(vec![0, 15, 255]));
        assert_eq!(unhex("0g"), None);
        assert_eq!(unhex("abc"), None);
    }

    #[test]
    fn paths_join_whether_or_not_the_server_sends_the_prefix() {
        assert_eq!(join("", "a/b"), "a/b");
        assert_eq!(join("a", "a/b"), "a/b");
        assert_eq!(join("a", "b"), "a/b");
        assert_eq!(join("a", "/a/b"), "a/b");
    }

    #[test]
    fn addresses_leave_out_an_empty_context() {
        let address = Address { hash: vec![0xab; 2], context: vec![0; 16] };
        assert_eq!(address.path(), "abab");
        let address = Address { hash: vec![0xab; 2], context: vec![1] };
        assert_eq!(address.path(), "abab-01");
    }
}
