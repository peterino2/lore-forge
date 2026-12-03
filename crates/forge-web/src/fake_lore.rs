//! A small in-process stand-in for `loreserver`'s read side, for the repository browser's
//! tests: the revision, repository and thin client gRPC services, and the HTTP content route.
//! Every read must carry the reader's headers for repository [`REPO`], or it is refused.
//!
//! `RepositoryCreate` does what loreserver v0.14.0 does with lore-forge as its registry: it
//! calls `RepositoryRegister` with the caller's `authorization` header and stops if that
//! fails. A name ending in `/broken` then fails as if storing it had, after registering.
//!
//! The repository holds three revisions:
//!
//! ```text
//! main     r2 "Edit the readme"  README.md changed
//!          r1 "First revision"   README.md, src/main.rs
//! feature  r3 "Add the logo"     art/logo.png (binary), from r1
//! ```

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;

use forge_lore::proto::lore::model::v1 as model;
use forge_lore::proto::lore::repository::v1 as repository;
use forge_lore::proto::lore::revision::v1 as revision;
use forge_lore::proto::lore::thin_client::v1 as thin;
use tokio_stream::Stream;
use tonic::Request;
use tonic::Response;
use tonic::Status;

/// The repository the fake serves.
pub const REPO: [u8; 16] = [3; 16];
pub const MAIN: [u8; 16] = [1; 16];
pub const FEATURE: [u8; 16] = [2; 16];
pub const R1: [u8; 32] = [11; 32];
pub const R2: [u8; 32] = [12; 32];
pub const R3: [u8; 32] = [21; 32];

type Stream_<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

fn stream<T: Send + 'static>(items: Vec<T>) -> Stream_<T> {
    Box::pin(tokio_stream::iter(items.into_iter().map(Ok)))
}

/// Blob contents by the first byte of their hash.
fn blob(hash: u8) -> Option<&'static [u8]> {
    match hash {
        1 => Some(b"hello\n"),
        2 => Some(b"hello\nworld\n"),
        3 => Some(b"fn main() {}\n"),
        4 => Some(b"\x89PNG\r\n\x1a\n\0\0\0"),
        _ => None,
    }
}

struct Rev {
    sig: [u8; 32],
    branch: [u8; 16],
    number: u64,
    message: &'static str,
    parent: Option<[u8; 32]>,
    files: &'static [(&'static str, u8)],
}

const REVS: [Rev; 3] = [
    Rev { sig: R1, branch: MAIN, number: 1, message: "First revision", parent: None, files: &[("README.md", 1), ("src/main.rs", 3)] },
    Rev { sig: R2, branch: MAIN, number: 2, message: "Edit the readme", parent: Some(R1), files: &[("README.md", 2), ("src/main.rs", 3)] },
    Rev { sig: R3, branch: FEATURE, number: 1, message: "Add the logo", parent: Some(R1), files: &[("README.md", 1), ("art/logo.png", 4), ("src/main.rs", 3)] },
];

fn find(sig: &[u8]) -> Result<&'static Rev, Status> {
    REVS.iter().find(|rev| rev.sig == sig).ok_or_else(|| Status::failed_precondition("A required Auth entity was not found"))
}

fn address(hash: u8) -> model::Address {
    model::Address { hash: vec![hash; 32], context: vec![0; 16] }
}

fn record(rev: &Rev, author: &str) -> thin::Revision {
    thin::Revision {
        signature: rev.sig.to_vec(),
        identifier: Some(model::RevisionIdentifier { branch_id: rev.branch.to_vec(), number: rev.number }),
        commit_message: rev.message.to_owned(),
        timestamp: 1_764_000_000_000 + rev.number * 60_000 + u64::from(rev.branch[0]) * 1000,
        created_by: author.to_owned(),
        committed_by: author.to_owned(),
        metadata: Vec::new(),
        parent_self: rev.parent.map(|parent| thin::revision::Parent { signature: parent.to_vec(), identifier: None }),
        parent_other: None,
        number: rev.number,
    }
}

/// Refuses calls without a bearer token and this repository's ID in both headers.
fn check<T>(request: &Request<T>) -> Result<(), Status> {
    let metadata = request.metadata();
    let bearer = metadata.get("authorization").and_then(|v| v.to_str().ok()).is_some_and(|v| v.starts_with("Bearer ey"));
    let repo = |key: &str| metadata.get_bin(key).and_then(|v| v.to_bytes().ok()).is_some_and(|v| v.as_ref() == REPO);
    if bearer && repo("lore-partition-bin") && repo("urc-repository-id-bin") {
        Ok(())
    } else {
        Err(Status::permission_denied("Not allowed"))
    }
}

fn start_sig(start: Option<&[u8]>, branch: Option<&[u8]>) -> Result<[u8; 32], Status> {
    if let Some(sig) = start {
        return Ok(find(sig)?.sig);
    }
    match branch {
        Some(b) if b == MAIN => Ok(R2),
        Some(b) if b == FEATURE => Ok(R3),
        _ => Err(Status::failed_precondition("A required Auth entity was not found")),
    }
}

/// The registry the fake asks before creating a repository, set once the app's issuer exists.
pub type Registry = Arc<OnceLock<forge_lore::Directory>>;

/// The fake. `author` is the user ID recorded on every revision.
#[derive(Clone)]
pub struct FakeLore {
    pub author: String,
    registry: Registry,
    /// The names of the repositories created.
    created: Arc<Mutex<BTreeSet<String>>>,
}

#[tonic::async_trait]
impl revision::revision_service_server::RevisionService for FakeLore {
    async fn branch_create(&self, _: Request<revision::BranchCreateRequest>) -> Result<Response<revision::BranchCreateResponse>, Status> {
        Err(Status::unimplemented("fake"))
    }
    async fn branch_delete(&self, _: Request<revision::BranchDeleteRequest>) -> Result<Response<revision::BranchDeleteResponse>, Status> {
        Err(Status::unimplemented("fake"))
    }
    async fn branch_get(&self, _: Request<revision::BranchGetRequest>) -> Result<Response<revision::BranchGetResponse>, Status> {
        Err(Status::unimplemented("fake"))
    }
    type BranchListStream = Stream_<revision::BranchListResponse>;
    async fn branch_list(&self, request: Request<revision::BranchListRequest>) -> Result<Response<Self::BranchListStream>, Status> {
        check(&request)?;
        let branch = |id: [u8; 16], name: &str, latest: [u8; 32]| revision::BranchListResponse {
            branch: Some(model::Branch { id: id.to_vec(), name: name.to_owned(), latest: latest.to_vec(), ..Default::default() }),
        };
        // The server's order, not the default branch first.
        Ok(Response::new(stream(vec![branch(FEATURE, "feature", R3), branch(MAIN, "main", R2)])))
    }
    async fn branch_push(&self, _: Request<revision::BranchPushRequest>) -> Result<Response<revision::BranchPushResponse>, Status> {
        Err(Status::unimplemented("fake"))
    }
    async fn branch_metadata_get(&self, _: Request<revision::BranchMetadataGetRequest>) -> Result<Response<revision::BranchMetadataGetResponse>, Status> {
        Err(Status::unimplemented("fake"))
    }
    async fn branch_metadata_set(&self, _: Request<revision::BranchMetadataSetRequest>) -> Result<Response<revision::BranchMetadataSetResponse>, Status> {
        Err(Status::unimplemented("fake"))
    }
    async fn revision_list(&self, request: Request<revision::RevisionListRequest>) -> Result<Response<revision::RevisionListResponse>, Status> {
        use revision::revision_list_request::Start;
        check(&request)?;
        let mut at = match &request.get_ref().start {
            Some(Start::Signature(sig)) => start_sig(Some(sig), None)?,
            Some(Start::Identifier(id)) => start_sig(None, Some(&id.branch_id))?,
            None => return Err(Status::invalid_argument("start")),
        };
        let mut items = Vec::new();
        loop {
            let rev = find(&at)?;
            items.push(model::RevisionItem { number: rev.number, signature: rev.sig.to_vec(), ..Default::default() });
            match rev.parent {
                Some(parent) => at = parent,
                None => break,
            }
        }
        Ok(Response::new(revision::RevisionListResponse { items, signature_forward: None, signature_backward: None }))
    }
}

#[tonic::async_trait]
impl repository::repository_service_server::RepositoryService for FakeLore {
    async fn repository_create(&self, request: Request<repository::RepositoryCreateRequest>) -> Result<Response<repository::RepositoryCreateResponse>, Status> {
        use forge_lore::proto::repository_registry_service_server::RepositoryRegistryService;
        let authorization = request.metadata().get("authorization").cloned();
        let message = request.into_inner();
        if message.id.len() != 16 || message.id.iter().all(|byte| *byte == 0) {
            return Err(Status::invalid_argument("Repository id must not be zero"));
        }
        if message.default_branch_name.is_empty() {
            return Err(Status::invalid_argument("Invalid branch name"));
        }
        if self.created.lock().unwrap().contains(&message.name) {
            return Err(Status::already_exists(format!("Repository {} already exist", message.name)));
        }
        let registry = self.registry.get().ok_or_else(|| Status::internal("no registry"))?;
        let mut register = Request::new(forge_lore::proto::RepositoryRegisterRequest { id: message.id.clone(), name: message.name.clone() });
        if let Some(authorization) = authorization {
            register.metadata_mut().insert("authorization", authorization);
        }
        registry.repository_register(register).await.map_err(|status| match status.code() {
            // As loreserver reports it.
            tonic::Code::NotFound => Status::failed_precondition("A required Auth entity was not found"),
            _ => status,
        })?;
        if message.name.ends_with("/broken") {
            return Err(Status::internal("Failed to store metadata"));
        }
        self.created.lock().unwrap().insert(message.name.clone());
        Ok(Response::new(repository::RepositoryCreateResponse {
            repository: Some(model::Repository {
                id: message.id,
                name: message.name,
                default_branch_id: message.default_branch_id,
                default_branch_name: message.default_branch_name,
                ..Default::default()
            }),
        }))
    }
    async fn repository_delete(&self, _: Request<repository::RepositoryDeleteRequest>) -> Result<Response<repository::RepositoryDeleteResponse>, Status> {
        Err(Status::unimplemented("fake"))
    }
    async fn repository_get(&self, request: Request<repository::RepositoryGetRequest>) -> Result<Response<repository::RepositoryGetResponse>, Status> {
        check(&request)?;
        Ok(Response::new(repository::RepositoryGetResponse {
            repository: Some(model::Repository { id: REPO.to_vec(), default_branch_id: MAIN.to_vec(), default_branch_name: "main".into(), ..Default::default() }),
        }))
    }
    type RepositoryListStream = Stream_<repository::RepositoryListResponse>;
    async fn repository_list(&self, _: Request<repository::RepositoryListRequest>) -> Result<Response<Self::RepositoryListStream>, Status> {
        Err(Status::unimplemented("fake"))
    }
    async fn repository_metadata_get(&self, _: Request<repository::RepositoryMetadataGetRequest>) -> Result<Response<repository::RepositoryMetadataGetResponse>, Status> {
        Err(Status::unimplemented("fake"))
    }
    async fn repository_metadata_set(&self, _: Request<repository::RepositoryMetadataSetRequest>) -> Result<Response<repository::RepositoryMetadataSetResponse>, Status> {
        Err(Status::unimplemented("fake"))
    }
}

#[tonic::async_trait]
impl thin::thin_client_service_server::ThinClientService for FakeLore {
    type ContentDiffStream = Stream_<thin::ContentDiffResponse>;
    async fn content_diff(&self, _: Request<thin::ContentDiffRequest>) -> Result<Response<Self::ContentDiffStream>, Status> {
        // As in loreserver.
        Err(Status::unimplemented("ContentDiff"))
    }

    async fn revision_info(&self, request: Request<thin::RevisionInfoRequest>) -> Result<Response<thin::RevisionInfoResponse>, Status> {
        use thin::revision_info_request::Query;
        check(&request)?;
        let sig = match &request.get_ref().query {
            Some(Query::Signature(sig)) => start_sig(Some(sig), None)?,
            Some(Query::Identifier(id)) => start_sig(None, Some(&id.branch_id))?,
            None => return Err(Status::invalid_argument("query")),
        };
        Ok(Response::new(thin::RevisionInfoResponse { revision: Some(record(find(&sig)?, &self.author)) }))
    }

    type RevisionDiffStream = Stream_<thin::RevisionDiffResponse>;
    async fn revision_diff(&self, request: Request<thin::RevisionDiffRequest>) -> Result<Response<Self::RevisionDiffStream>, Status> {
        use thin::revision_diff_request::QueryFrom;
        use thin::revision_diff_request::QueryTo;
        use thin::revision_diff_response::Payload;
        check(&request)?;
        let (Some(QueryFrom::SignatureFrom(from)), Some(QueryTo::SignatureTo(to))) = (&request.get_ref().query_from, &request.get_ref().query_to) else {
            return Err(Status::invalid_argument("the fake takes signatures"));
        };
        let (from, to) = (find(from)?, find(to)?);
        let before: BTreeMap<_, _> = from.files.iter().copied().collect();
        let after: BTreeMap<_, _> = to.files.iter().copied().collect();
        let mut changes = Vec::new();
        for path in before.keys().chain(after.keys()).collect::<BTreeSet<_>>() {
            let (action, old, new) = match (before.get(path), after.get(path)) {
                (None, Some(&new)) => (thin::Action::Add, None, Some(new)),
                (Some(&old), None) => (thin::Action::Delete, Some(old), None),
                (Some(&old), Some(&new)) if old != new => (thin::Action::Keep, Some(old), Some(new)),
                _ => continue,
            };
            changes.push(thin::RevisionDiffResponse {
                payload: Some(Payload::Change(thin::DiffChange {
                    path: path.to_string(),
                    action: action as i32,
                    node_type: thin::NodeType::File as i32,
                    content_from: old.map(address),
                    content_to: new.map(address),
                    ..Default::default()
                })),
            });
        }
        Ok(Response::new(stream(changes)))
    }

    type RevisionTreeStream = Stream_<thin::RevisionTreeResponse>;
    async fn revision_tree(&self, request: Request<thin::RevisionTreeRequest>) -> Result<Response<Self::RevisionTreeStream>, Status> {
        use thin::revision_tree_request::Query;
        use thin::revision_tree_response::Payload;
        check(&request)?;
        let query = request.get_ref();
        let sig = match &query.query {
            Some(Query::Signature(sig)) => start_sig(Some(sig), None)?,
            Some(Query::Identifier(id)) => start_sig(None, Some(&id.branch_id))?,
            None => return Err(Status::invalid_argument("query")),
        };
        let rev = find(&sig)?;
        let prefix = query.path_prefix.clone().unwrap_or_default();
        let depth = query.max_depth.unwrap_or(0) as usize;
        // Every file and every directory above it, as full paths.
        let mut entries: BTreeMap<String, Option<u8>> = BTreeMap::new();
        for (path, hash) in rev.files {
            let parts: Vec<&str> = path.split('/').collect();
            for i in 1..parts.len() {
                entries.entry(parts[..i].join("/")).or_insert(None);
            }
            entries.insert(path.to_string(), Some(*hash));
        }
        let mut out = vec![thin::RevisionTreeResponse {
            payload: Some(Payload::Header(thin::RevisionTreeHeader { identifier: None, signature: rev.sig.to_vec(), last_revision_included: query.include_last_revision })),
        }];
        if query.include_last_revision {
            out.push(thin::RevisionTreeResponse { payload: Some(Payload::Revision(thin::TreeRevision { index: 1, revision: Some(record(rev, &self.author)), link_repository_index: 0 })) });
        }
        for (path, hash) in entries {
            let below = if prefix.is_empty() { Some(path.as_str()) } else { path.strip_prefix(&format!("{prefix}/")) };
            let Some(below) = below else { continue };
            if depth > 0 && below.split('/').count() > depth {
                continue;
            }
            out.push(thin::RevisionTreeResponse {
                payload: Some(Payload::Node(thin::TreeNode {
                    path,
                    node_type: if hash.is_some() { thin::NodeType::File } else { thin::NodeType::Directory } as i32,
                    address: hash.map(address),
                    size: hash.and_then(blob).map_or(0, |b| b.len() as u64),
                    last_revision_index: if query.include_last_revision { 1 } else { 0 },
                    ..Default::default()
                })),
            });
        }
        if out.len() <= 2 && !prefix.is_empty() && !rev.files.iter().any(|(p, _)| p.starts_with(&format!("{prefix}/"))) {
            return Err(Status::failed_precondition("no such path"));
        }
        Ok(Response::new(stream(out)))
    }
}

/// Starts the fake on two local ports, returning the gRPC and HTTP base URLs and the registry
/// to set before creating repositories.
pub async fn start(author: &str) -> (String, String, Registry) {
    use axum::extract::Path;
    use axum::http::HeaderMap;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    let registry = Registry::default();
    let fake = FakeLore { author: author.to_owned(), registry: registry.clone(), created: Arc::default() };
    let grpc = tonic::service::Routes::new(revision::revision_service_server::RevisionServiceServer::new(fake.clone()))
        .add_service(repository::repository_service_server::RepositoryServiceServer::new(fake.clone()))
        .add_service(thin::thin_client_service_server::ThinClientServiceServer::new(fake))
        .into_axum_router();
    let content = axum::Router::new().route(
        "/v1/repository/{repo}/content/{address}",
        axum::routing::get(|Path((repo, address)): Path<(String, String)>, headers: HeaderMap| async move {
            let bearer = headers.get("authorization").and_then(|v| v.to_str().ok()).is_some_and(|v| v.starts_with("Bearer ey"));
            if !bearer {
                return StatusCode::UNAUTHORIZED.into_response();
            }
            if repo != forge_lore::reader::hex(&REPO) {
                return StatusCode::FORBIDDEN.into_response();
            }
            let hash = forge_lore::reader::unhex(address.split('-').next().unwrap_or_default()).and_then(|h| h.first().copied());
            match hash.and_then(blob) {
                Some(bytes) => bytes.to_vec().into_response(),
                None => StatusCode::NOT_FOUND.into_response(),
            }
        }),
    );
    let serve = |router: axum::Router| async move {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        url
    };
    (serve(grpc).await, serve(content).await, registry)
}
