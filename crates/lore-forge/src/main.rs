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
    LoreserverConfig(LoreserverConfigArgs),
    /// Print a new secret key for LORE_FORGE_SECRET_KEY.
    GenerateSecretKey,
    /// Create an account directly in the database, reading its password from standard input.
    CreateUser(CreateUserArgs),
    /// Make a new token signing key current. The previous key keeps verifying; the one before
    /// it is retired. A running server picks the change up within a minute.
    RotateSigningKey(DataDir),
    /// Write a consistent copy of the database to a new file while the server runs.
    BackupDatabase(BackupArgs),
}

#[derive(Args)]
struct LoreserverConfigArgs {
    #[command(flatten)]
    urls: Urls,
    /// The directory for loreserver's repository stores. Without it they go to the system
    /// temporary directory, which a reboot can clear.
    #[arg(long, env = "LORE_FORGE_LORESERVER_STORE")]
    store: Option<PathBuf>,
    /// PEM certificate for loreserver's QUIC and gRPC endpoints, for the host in the Lore URL.
    #[arg(long, env = "LORE_FORGE_LORESERVER_TLS_CERT", requires = "tls_key")]
    tls_cert: Option<PathBuf>,
    /// The certificate's PEM private key.
    #[arg(long, env = "LORE_FORGE_LORESERVER_TLS_KEY", requires = "tls_cert")]
    tls_key: Option<PathBuf>,
    /// Use the certificate for QUIC only and keep gRPC plaintext, because a proxy in front ends
    /// TLS on the gRPC port. lore-forge then reads loreserver's gRPC over plain http.
    #[arg(long, env = "LORE_FORGE_LORESERVER_GRPC_TLS_AT_PROXY", requires = "tls_cert")]
    grpc_tls_at_proxy: bool,
    /// loreserver's QUIC and gRPC port (default 41337).
    #[arg(long)]
    port: Option<u16>,
    /// loreserver's HTTP port (default 41339), bound to loopback.
    #[arg(long)]
    http_port: Option<u16>,
    /// Write the configuration to this file instead of standard output.
    #[arg(long)]
    output: Option<PathBuf>,
}

fn loreserver_config(args: LoreserverConfigArgs) -> anyhow::Result<()> {
    let settings = forge_lore::LoreserverSettings {
        store: args.store,
        tls: args.tls_cert.zip(args.tls_key),
        grpc_tls_at_proxy: args.grpc_tls_at_proxy,
        port: args.port,
        http_port: args.http_port,
    };
    let toml = forge_lore::loreserver_config(&args.urls.issuer_config()?, &settings);
    match args.output {
        None => print!("{toml}"),
        Some(path) => {
            // Replaced whole, so loreserver never reads half a file.
            let partial = path.with_extension("toml.partial");
            std::fs::write(&partial, toml).with_context(|| format!("writing {}", partial.display()))?;
            std::fs::rename(&partial, &path).with_context(|| format!("writing {}", path.display()))?;
        }
    }
    Ok(())
}

#[derive(Args)]
struct BackupArgs {
    /// Where the database lives.
    #[arg(long, env = "LORE_FORGE_DATA_DIR", default_value = "./data")]
    data_dir: PathBuf,
    /// The file to write. It must not exist yet.
    to: PathBuf,
}

async fn backup_database(args: BackupArgs) -> anyhow::Result<()> {
    if args.to.exists() {
        bail!("{} already exists", args.to.display());
    }
    let database = args.data_dir.join(forge_store::DATABASE_FILE);
    if !database.is_file() {
        bail!("there is no database at {}", database.display());
    }
    forge_store::backup_database(&args.data_dir, &args.to).await?;
    println!("wrote {}", args.to.display());
    Ok(())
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
    /// The remote Lore clients use, shown in clone and login instructions, such as
    /// `lores://lore.example.com:41337`. By default derived from the Lore URL: `lores://`, or
    /// `lore://` for a loopback host.
    #[arg(long, env = "LORE_FORGE_LORE_REMOTE")]
    lore_remote: Option<String>,
    /// Directory of desktop client archives offered at /download, as written by
    /// scripts/build-desktop-dist.sh. Unset: the page says none are published.
    #[arg(long, env = "LORE_FORGE_DOWNLOADS_DIR")]
    downloads_dir: Option<PathBuf>,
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

/// The key that encrypts the token signing keys: `LORE_FORGE_SECRET_KEY`, the file
/// `LORE_FORGE_SECRET_KEY_FILE` names, or the systemd credential `secret-key`.
fn secret_key() -> anyhow::Result<SecretKey> {
    if let Ok(text) = std::env::var("LORE_FORGE_SECRET_KEY") {
        return SecretKey::from_base64(text.trim()).context("LORE_FORGE_SECRET_KEY");
    }
    let file = std::env::var_os("LORE_FORGE_SECRET_KEY_FILE").map(PathBuf::from).or_else(|| {
        std::env::var_os("CREDENTIALS_DIRECTORY").map(|dir| PathBuf::from(dir).join("secret-key"))
    });
    if let Some(path) = file {
        let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        return SecretKey::from_base64(text.trim()).with_context(|| format!("the secret key in {}", path.display()));
    }
    bail!(
        "neither LORE_FORGE_SECRET_KEY nor LORE_FORGE_SECRET_KEY_FILE is set, and there is no \
         systemd credential `secret-key`. The key encrypts the \
         token signing keys; create one with `lore-forge generate-secret-key` and keep it outside \
         the data directory"
    )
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
    let remote = args.lore_remote.unwrap_or_else(|| forge_web::default_lore_remote(&issuer.config().lore_url));
    let state =
        forge_web::AppState::new(pool, issuer.clone(), oauth, lore, remote).with_downloads(args.downloads_dir);
    let web = forge_web::router(state);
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
            stop_signal().await;
            tracing::info!("shutting down");
        })
        .await?;
    Ok(())
}

/// Ctrl-C, or SIGTERM, which service managers send.
async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::SignalKind;
        use tokio::signal::unix::signal;
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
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
        Command::LoreserverConfig(args) => loreserver_config(args),
        Command::GenerateSecretKey => {
            println!("{}", SecretKey::generate_base64());
            Ok(())
        }
        Command::CreateUser(args) => create_user(args).await,
        Command::RotateSigningKey(args) => rotate_signing_key(args).await,
        Command::BackupDatabase(args) => backup_database(args).await,
    }
}
