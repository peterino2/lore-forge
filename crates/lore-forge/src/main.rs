//! The lore-forge server.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use anyhow::bail;
use clap::Args;
use clap::Parser;
use clap::Subcommand;
use forge_id::Issuer;
use forge_id::IssuerConfig;
use forge_id::crypto::SecretKey;
use forge_id::keys::Keys;
use forge_id::users;
use forge_id::users::InstanceRole;
use forge_id::users::NewUser;
use forge_lore::Directory;
use forge_store::Store;
use tower::ServiceExt;
use tower_http::trace::TraceLayer;
use url::Url;

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the server.
    Serve(ServeArgs),
    /// Print the loreserver configuration that makes Lore trust this lore-forge.
    LoreserverConfig(Urls),
    /// Print a new secret key for LORE_FORGE_SECRET_KEY.
    GenerateSecretKey,
    /// Create an account directly in the database, reading its password from standard input.
    CreateUser(CreateUserArgs),
    /// Make a new token signing key current. The previous key keeps verifying; the one before
    /// it is retired. A running server picks the change up within a minute.
    RotateSigningKey(DataDir),
}

#[derive(Args)]
struct DataDir {
    /// Where the database lives.
    #[arg(long, env = "LORE_FORGE_DATA_DIR", default_value = "./data")]
    data_dir: PathBuf,
}

async fn rotate_signing_key(args: DataDir) -> anyhow::Result<()> {
    let store = Store::open(&args.data_dir).await?;
    let keys = Keys::load_or_create(store.pool().clone(), secret_key()?).await?;
    keys.rotate().await?;
    let (kid, _) = keys.current().await?.context("no current key after rotating")?;
    println!("current signing key is now {kid}");
    Ok(())
}

#[derive(Args)]
struct CreateUserArgs {
    /// Where the database lives.
    #[arg(long, env = "LORE_FORGE_DATA_DIR", default_value = "./data")]
    data_dir: PathBuf,
    #[arg(long)]
    username: String,
    #[arg(long)]
    display_name: String,
    /// Make the account an instance admin.
    #[arg(long)]
    admin: bool,
}

async fn create_user(args: CreateUserArgs) -> anyhow::Result<()> {
    let mut password = String::new();
    std::io::stdin().read_line(&mut password).context("reading the password from stdin")?;
    let password = password.trim_end_matches(['\r', '\n']);
    let store = Store::open(&args.data_dir).await?;
    let role = if args.admin { InstanceRole::Admin } else { InstanceRole::Member };
    let user = users::create(store.pool(), NewUser {
        username: &args.username,
        display_name: &args.display_name,
        password: Some(password),
        role,
    })
    .await?;
    println!("created {} ({})", user.username, user.id);
    Ok(())
}

#[derive(Args)]
struct Urls {
    /// lore-forge's canonical public URL. It is the token issuer, so it must not change once
    /// loreserver trusts it.
    #[arg(long, env = "LORE_FORGE_PUBLIC_URL")]
    public_url: Url,
    /// The loreserver deployment's URL. It is the tokens' audience and the base of the
    /// resource template.
    #[arg(long, env = "LORE_FORGE_LORE_URL")]
    lore_url: Url,
    /// The public OAuth client ID the Lore CLI presents.
    #[arg(long, env = "LORE_FORGE_CLIENT_ID", default_value = "lore-cli")]
    client_id: String,
}

impl Urls {
    fn issuer_config(&self) -> anyhow::Result<IssuerConfig> {
        for (name, url) in [("public URL", &self.public_url), ("Lore URL", &self.lore_url)] {
            if url.query().is_some() || url.fragment().is_some() || url.host_str().is_none() {
                bail!("the {name} must be a plain http or https URL");
            }
            if !matches!(url.scheme(), "http" | "https") {
                bail!("the {name} must use http or https");
            }
        }
        if self.public_url.scheme() == "http" && !is_loopback(&self.public_url) {
            tracing::warn!("the public URL is plain http: use https outside local development");
        }
        Ok(IssuerConfig::new(&self.public_url, &self.lore_url, &self.client_id))
    }
}

fn is_loopback(url: &Url) -> bool {
    matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
}

#[derive(Args)]
struct ServeArgs {
    #[command(flatten)]
    urls: Urls,
    /// Where the database lives.
    #[arg(long, env = "LORE_FORGE_DATA_DIR", default_value = "./data")]
    data_dir: PathBuf,
    /// Address to listen on. Web pages, the issuer and Lore's gRPC directory share it.
    #[arg(long, env = "LORE_FORGE_LISTEN", default_value = "127.0.0.1:8080")]
    listen: SocketAddr,
    /// loreserver's public gRPC endpoint, which the repository browser reads. Plain http
    /// unless loreserver's `[server.grpc]` has a certificate.
    #[arg(long, env = "LORE_FORGE_LORE_GRPC_URL", default_value = "http://127.0.0.1:41337")]
    lore_grpc_url: String,
    /// loreserver's HTTP endpoint, from which the repository browser reads file content.
    #[arg(long, env = "LORE_FORGE_LORE_HTTP_URL", default_value = "http://127.0.0.1:41339")]
    lore_http_url: String,
}

/// Whether a request is gRPC, which goes to Lore's directory services rather than the web
/// routes. Both share one port, so a deployment exposes one address as both lore-forge's
/// public URL and Lore's `user_url`.
fn is_grpc(request: &axum::extract::Request) -> bool {
    request
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/grpc"))
}

fn secret_key() -> anyhow::Result<SecretKey> {
    let text = std::env::var("LORE_FORGE_SECRET_KEY").context(
        "LORE_FORGE_SECRET_KEY is not set. It encrypts the token signing keys; create one with \
         `lore-forge generate-secret-key` and keep it outside the data directory",
    )?;
    SecretKey::from_base64(&text).context("LORE_FORGE_SECRET_KEY")
}

async fn serve(args: ServeArgs) -> anyhow::Result<()> {
    let config = args.urls.issuer_config()?;
    let secret = secret_key()?;
    std::fs::create_dir_all(&args.data_dir)
        .with_context(|| format!("creating {}", args.data_dir.display()))?;
    let store = Store::open(&args.data_dir).await?;
    let pool = store.pool().clone();
    let keys = Arc::new(Keys::load_or_create(pool.clone(), secret.clone()).await?);
    // Picks up rotations made with `rotate-signing-key` while the server runs.
    let reloading = keys.clone();
    tokio::spawn(async move {
        let mut every = tokio::time::interval(std::time::Duration::from_secs(60));
        every.tick().await;
        loop {
            every.tick().await;
            if let Err(error) = reloading.reload().await {
                tracing::error!("reloading signing keys: {error}");
            }
        }
    });
    let issuer = Arc::new(Issuer::new(pool.clone(), keys, config));
    let oauth = forge_id::oauth::OAuth::new(pool.clone(), secret);

    let grpc = Directory::new(pool.clone(), issuer.clone()).routes().into_axum_router();
    let lore = forge_lore::reader::Lore::new(&args.lore_grpc_url, &args.lore_http_url).map_err(anyhow::Error::msg)?;
    let web = forge_web::router(forge_web::AppState::new(pool, issuer.clone(), oauth, lore));
    let app = axum::Router::new()
        .fallback_service(tower::service_fn(move |request: axum::extract::Request| {
            let target = if is_grpc(&request) { grpc.clone() } else { web.clone() };
            target.oneshot(request)
        }))
        .layer(TraceLayer::new_for_http());

    let listener = tokio::net::TcpListener::bind(args.listen)
        .await
        .with_context(|| format!("listening on {}", args.listen))?;
    tracing::info!(
        listen = %args.listen,
        issuer = %issuer.config().issuer,
        lore = %issuer.config().lore_url,
        "lore-forge is serving"
    );
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
            tracing::info!("shutting down");
        })
        .await?;
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,sqlx=warn,tower_http=info".into()),
        )
        .init();
    match Cli::parse().command {
        Command::Serve(args) => serve(args).await,
        Command::LoreserverConfig(urls) => {
            print!("{}", forge_lore::loreserver_config(&urls.issuer_config()?));
            Ok(())
        }
        Command::GenerateSecretKey => {
            println!("{}", SecretKey::generate_base64());
            Ok(())
        }
        Command::CreateUser(args) => create_user(args).await,
        Command::RotateSigningKey(args) => rotate_signing_key(args).await,
    }
}
