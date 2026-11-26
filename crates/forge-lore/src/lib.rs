//! lore-forge's side of Lore's protocols.
//!
//! This is the only crate that depends on Lore's protocol definitions, vendored under
//! `proto/` and pinned to a Lore commit. It serves the two gRPC services Lore reaches at
//! `[environment.endpoint] user_url`:
//!
//! - `lore.user.v1.RepositoryRegistryService`, which `loreserver` calls before creating or
//!   deleting a repository, and for `lore repository list`;
//! - `lore.user.v1.UserService`, which Lore clients call to show names for user IDs.
//!
//! It also renders the `loreserver` configuration that points Lore at lore-forge, and reads
//! repositories from `loreserver` for the web UI ([`reader`]).

use std::pin::Pin;
use std::sync::Arc;

use forge_access::repos;
use forge_access::repos::RegistryError;
use forge_id::Issuer;
use forge_id::issuer::Claims;
use forge_id::issuer::LiveError;
use forge_id::users;
use forge_store::SqlitePool;
use tokio_stream::Stream;
use tonic::Request;
use tonic::Response;
use tonic::Status;
use tonic_types::ErrorDetails;
use tonic_types::StatusExt;

pub mod reader;

#[allow(clippy::all, unreachable_pub)]
pub mod proto {
    tonic::include_proto!("lore.user.v1");

    /// The loreserver services the repository browser reads, nested as their packages are, so
    /// the generated cross-package paths resolve.
    pub mod lore {
        pub mod model {
            pub mod v1 {
                tonic::include_proto!("lore.model.v1");
            }
        }
        pub mod revision {
            pub mod v1 {
                tonic::include_proto!("lore.revision.v1");
            }
        }
        pub mod repository {
            pub mod v1 {
                tonic::include_proto!("lore.repository.v1");
            }
        }
        pub mod thin_client {
            pub mod v1 {
                tonic::include_proto!("lore.thin_client.v1");
            }
        }
    }
}

use proto::repository_registry_service_server::RepositoryRegistryService;
use proto::repository_registry_service_server::RepositoryRegistryServiceServer;
use proto::user_service_server::UserService;
use proto::user_service_server::UserServiceServer;

/// Serves Lore's user directory and repository registry from lore-forge's database.
#[derive(Clone)]
pub struct Directory {
    pool: SqlitePool,
    issuer: Arc<Issuer>,
}

impl Directory {
    pub fn new(pool: SqlitePool, issuer: Arc<Issuer>) -> Self {
        Directory { pool, issuer }
    }

    /// Both services, ready to mount at `user_url`.
    pub fn routes(&self) -> tonic::service::Routes {
        tonic::service::Routes::new(UserServiceServer::new(self.clone()))
            .add_service(RepositoryRegistryServiceServer::new(self.clone()))
    }

    /// The caller, from the `authorization: Bearer` metadata. Accepts login tokens and
    /// repository-scoped tokens, since `loreserver` forwards either.
    async fn caller<T>(&self, request: &Request<T>) -> Result<Claims, Status> {
        let token = request
            .metadata()
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| {
                value.strip_prefix("Bearer ").or_else(|| value.strip_prefix("bearer "))
            })
            .ok_or_else(|| Status::unauthenticated("a bearer token is required"))?;
        match self.issuer.verify_live(token.trim()).await {
            Ok(claims) => Ok(claims),
            Err(LiveError::Invalid(error)) => {
                tracing::debug!("directory refused a token: {error}");
                Err(Status::unauthenticated("the token is missing, invalid or expired"))
            }
            Err(LiveError::Database(error)) => Err(internal(error)),
        }
    }
}

fn internal(error: impl std::fmt::Display) -> Status {
    tracing::error!("directory error: {error}");
    Status::internal("internal error")
}

fn registry_status(error: RegistryError) -> Status {
    match error {
        RegistryError::InvalidName(reason) => {
            let details = ErrorDetails::with_error_info(
                "ERROR_REASON_INVALID_FORMAT",
                "lore.error.v1",
                [("field".to_owned(), "name".to_owned())],
            );
            Status::with_error_details(tonic::Code::InvalidArgument, reason.to_string(), details)
        }
        RegistryError::InvalidId => Status::invalid_argument("repository IDs are 16 bytes"),
        RegistryError::NamespaceNotFound(_) => Status::not_found(error.to_string()),
        RegistryError::PermissionDenied(_) => Status::permission_denied(error.to_string()),
        RegistryError::AlreadyExists => Status::already_exists(error.to_string()),
        RegistryError::Database(error) => internal(error),
    }
}

fn user_message(user: users::User) -> proto::User {
    proto::User { id: user.id, display_name: user.display_name, username: user.username }
}

#[tonic::async_trait]
impl UserService for Directory {
    async fn user_get(
        &self,
        request: Request<proto::UserGetRequest>,
    ) -> Result<Response<proto::UserGetResponse>, Status> {
        self.caller(&request).await?;
        let users = users::get_many(&self.pool, &request.get_ref().id).await.map_err(internal)?;
        Ok(Response::new(proto::UserGetResponse {
            user: users.into_iter().map(user_message).collect(),
        }))
    }

    async fn user_find(
        &self,
        request: Request<proto::UserFindRequest>,
    ) -> Result<Response<proto::UserFindResponse>, Status> {
        use proto::user_find_request::Query;
        self.caller(&request).await?;
        let found = match &request.get_ref().query {
            Some(Query::Username(name)) => users::find_by_username(&self.pool, name)
                .await
                .map(|user| user.into_iter().collect()),
            Some(Query::DisplayName(name)) => users::find_by_display_name(&self.pool, name).await,
            None => Ok(Vec::new()),
        }
        .map_err(internal)?;
        Ok(Response::new(proto::UserFindResponse {
            user: found.into_iter().map(user_message).collect(),
        }))
    }
}

type ListStream =
    Pin<Box<dyn Stream<Item = Result<proto::RepositoryListResponse, Status>> + Send + 'static>>;

#[tonic::async_trait]
impl RepositoryRegistryService for Directory {
    type RepositoryListStream = ListStream;

    async fn repository_list(
        &self,
        request: Request<proto::RepositoryListRequest>,
    ) -> Result<Response<Self::RepositoryListStream>, Status> {
        let caller = self.caller(&request).await?;
        let listed = repos::list_for_user(&self.pool, &caller.sub).await.map_err(internal)?;
        let messages: Vec<_> = listed
            .into_iter()
            .filter_map(|(repo, actions)| {
                let id = hex_to_bytes(&repo.id)?;
                let permission = actions.names().into_iter().map(str::to_owned).collect();
                Some(Ok(proto::RepositoryListResponse { id, permission }))
            })
            .collect();
        Ok(Response::new(Box::pin(tokio_stream::iter(messages))))
    }

    async fn repository_register(
        &self,
        request: Request<proto::RepositoryRegisterRequest>,
    ) -> Result<Response<proto::RepositoryRegisterResponse>, Status> {
        let caller = self.caller(&request).await?;
        let message = request.get_ref();
        let repo = repos::register(&self.pool, &caller.sub, &message.id, &message.name)
            .await
            .map_err(registry_status)?;
        tracing::info!(repo = %repo.full_name(), user = %caller.sub, "repository registered");
        Ok(Response::new(proto::RepositoryRegisterResponse {}))
    }

    async fn repository_unregister(
        &self,
        request: Request<proto::RepositoryUnregisterRequest>,
    ) -> Result<Response<proto::RepositoryUnregisterResponse>, Status> {
        let caller = self.caller(&request).await?;
        repos::unregister(&self.pool, &caller.sub, &request.get_ref().id)
            .await
            .map_err(registry_status)?;
        Ok(Response::new(proto::RepositoryUnregisterResponse {}))
    }
}

fn hex_to_bytes(hex: &str) -> Option<Vec<u8>> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok())
        .collect()
}

/// The `loreserver` settings that make it trust lore-forge: verify lore-forge's tokens with
/// per-repository authorization, advertise lore-forge as the OIDC issuer, and use
/// lore-forge as the user directory and repository registry.
pub fn loreserver_config(config: &forge_id::IssuerConfig) -> String {
    let quote = |value: &str| format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""));
    format!(
        "# Generated by lore-forge. Merge into loreserver's configuration.\n\
         # loreserver fetches lore-forge's signing keys at startup, so start lore-forge first.\n\
         \n\
         [server.auth]\n\
         jwt_issuer = {issuer}\n\
         jwt_audience = [{audience}]\n\
         jwt_typ = \"at+jwt\"\n\
         resource_claim = \"resources\"\n\
         \n\
         [server.auth.oidc]\n\
         client_id = {client_id}\n\
         scopes = [\"openid\", \"offline_access\"]\n\
         resource_template = {template}\n\
         \n\
         [environment.endpoint]\n\
         user_url = {issuer}\n",
        issuer = quote(&config.issuer),
        audience = quote(&config.lore_url),
        client_id = quote(&config.client_id),
        template = quote(&config.resource_template()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trip() {
        assert_eq!(hex_to_bytes("00ff10"), Some(vec![0, 255, 16]));
        assert_eq!(hex_to_bytes("0g"), None);
    }

    #[test]
    fn generated_config_names_lore_forge() {
        let config = forge_id::IssuerConfig::new(
            &"https://forge.example.com".parse().unwrap(),
            &"https://lore.example.com".parse().unwrap(),
            "lore-cli",
        );
        let toml = loreserver_config(&config);
        assert!(toml.contains("jwt_issuer = \"https://forge.example.com\""));
        assert!(toml.contains("jwt_audience = [\"https://lore.example.com\"]"));
        assert!(toml.contains("resource_template = \"https://lore.example.com/partitions/{id}\""));
        assert!(toml.contains("user_url = \"https://forge.example.com\""));
    }
}
