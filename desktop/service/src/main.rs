//! `forge-service`: the per-user client service the desktop GUI and the TUI connect to.
//!
//! It listens on a local socket private to the user (see `forge_protocol::Paths`) and exits
//! quietly when another service already holds it, so frontends may start it whenever they
//! cannot connect. Lore work goes through liblore, loaded at start from `LORE_FORGE_LIBLORE` or
//! from beside this executable; without it the service still runs and says why.

mod config;
mod lore;
mod server;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use forge_protocol::Paths;

use crate::config::Config;
use crate::server::Service;

#[derive(Parser)]
#[command(version, about = "The lore-forge client service")]
struct Args {
    /// Append the log to this file instead of writing it to stderr.
    #[arg(long)]
    log_file: Option<PathBuf>,
}

fn main() -> ExitCode {
    let args = Args::parse();
    init_logging(args.log_file.as_deref());
    let paths = match Paths::from_env() {
        Ok(paths) => paths,
        Err(error) => {
            tracing::error!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let config = match Config::load(&paths.config_file()) {
        Ok(config) => config,
        Err(error) => {
            tracing::error!("cannot read the configuration: {error}");
            return ExitCode::FAILURE;
        }
    };
    let liblore = lore::load();
    match &liblore {
        Ok(lore) => tracing::info!(version = lore.version(), "liblore loaded"),
        Err(error) => tracing::warn!("liblore not loaded: {error}"),
    }
    let runtime = tokio::runtime::Runtime::new().expect("a tokio runtime");
    let service = Service::new(config, paths.config_file(), liblore);
    // The service starts its Lore work once it holds the socket, not in a copy about to exit.
    let result = runtime.block_on(listen::run(Arc::clone(&service), &paths));
    // End the notification subscriptions, let liblore calls in flight finish, then drop the
    // library, which flushes its stores.
    {
        let _entered = runtime.enter();
        service.stop_watching();
    }
    runtime.shutdown_timeout(Duration::from_secs(10));
    drop(service);
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(listen::Error::AlreadyRunning) => {
            tracing::info!("another service is already running");
            ExitCode::SUCCESS
        }
        Err(listen::Error::Io(error)) => {
            tracing::error!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn init_logging(file: Option<&std::path::Path>) {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    let open = |path: &std::path::Path| {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::OpenOptions::new().create(true).append(true).open(path)
    };
    match file.map(open) {
        Some(Ok(file)) => builder.with_ansi(false).with_writer(Arc::new(file)).init(),
        Some(Err(error)) => {
            builder.with_writer(std::io::stderr).init();
            tracing::warn!("cannot open the log file, logging to stderr: {error}");
        }
        None => builder.with_writer(std::io::stderr).init(),
    }
}

mod listen {
    use super::*;

    pub enum Error {
        AlreadyRunning,
        Io(std::io::Error),
    }

    impl From<std::io::Error> for Error {
        fn from(error: std::io::Error) -> Self {
            Error::Io(error)
        }
    }

    /// Waits for Ctrl-C, or SIGTERM on Unix.
    async fn terminated() {
        #[cfg(unix)]
        {
            let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .expect("a SIGTERM handler");
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
    }

    #[cfg(unix)]
    pub async fn run(service: Arc<Service>, paths: &Paths) -> Result<(), Error> {
        use std::os::unix::fs::DirBuilderExt;
        use std::os::unix::fs::PermissionsExt;

        use tokio::net::UnixListener;
        use tokio::net::UnixStream;

        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&paths.runtime_dir)?;
        std::fs::create_dir_all(&paths.config_dir)?;
        let socket = paths.socket();
        // sun_path holds 104 bytes on macOS and 108 on Linux, terminator included.
        let limit = if cfg!(target_os = "macos") { 103 } else { 107 };
        if socket.as_os_str().len() > limit {
            return Err(Error::Io(std::io::Error::other(format!(
                "the socket path {} is longer than this system allows ({limit} bytes); \
                 point {} at a shorter directory",
                socket.display(),
                forge_protocol::DIR_ENV
            ))));
        }
        if socket.exists() {
            if UnixStream::connect(&socket).await.is_ok() {
                return Err(Error::AlreadyRunning);
            }
            tracing::info!(socket = %socket.display(), "removing a stale socket");
            std::fs::remove_file(&socket)?;
        }
        let listener = UnixListener::bind(&socket)?;
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
        tracing::info!(socket = %socket.display(), pid = std::process::id(), "forge-service is listening");
        service.start();

        let result = loop {
            tokio::select! {
                accepted = listener.accept() => match accepted {
                    Ok((stream, _)) => { tokio::spawn(Arc::clone(&service).serve(stream)); }
                    Err(error) => break Err(Error::Io(error)),
                },
                _ = service.stopped() => break Ok(()),
                _ = terminated() => break Ok(()),
            }
        };
        let _ = std::fs::remove_file(&socket);
        tracing::info!("forge-service stopped");
        result
    }

    #[cfg(windows)]
    pub async fn run(service: Arc<Service>, paths: &Paths) -> Result<(), Error> {
        use tokio::net::windows::named_pipe::ServerOptions;

        std::fs::create_dir_all(&paths.config_dir)?;
        let name = paths.pipe_name();
        // The first instance fails when another service holds the name. Remote clients are
        // refused; the pipe's default security admits only this user and administrators.
        let mut server = match ServerOptions::new().first_pipe_instance(true).reject_remote_clients(true).create(&name) {
            Ok(server) => server,
            Err(error) if error.raw_os_error() == Some(5) || error.raw_os_error() == Some(231) => {
                return Err(Error::AlreadyRunning);
            }
            Err(error) => return Err(Error::Io(error)),
        };
        tracing::info!(pipe = %name, pid = std::process::id(), "forge-service is listening");
        service.start();
        let result = loop {
            tokio::select! {
                connected = server.connect() => {
                    if let Err(error) = connected {
                        break Err(Error::Io(error));
                    }
                    let next = match ServerOptions::new().reject_remote_clients(true).create(&name) {
                        Ok(next) => next,
                        Err(error) => break Err(Error::Io(error)),
                    };
                    let stream = std::mem::replace(&mut server, next);
                    tokio::spawn(Arc::clone(&service).serve(stream));
                }
                _ = service.stopped() => break Ok(()),
                _ = terminated() => break Ok(()),
            }
        };
        tracing::info!("forge-service stopped");
        result
    }
}
