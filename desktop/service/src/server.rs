//! The service's state and the protocol over one connection.
//!
//! Milestone 1: workspaces come from `desktop.toml` and sync is **simulated**. liblore
//! replaces the simulation in milestone 2 (see `.ai/designs/desktop-client.md`).

use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use std::time::Instant;

use forge_protocol::Activity;
use forge_protocol::HelloParams;
use forge_protocol::HelloResult;
use forge_protocol::Notification;
use forge_protocol::PROTOCOL_VERSION;
use forge_protocol::Phase;
use forge_protocol::Request;
use forge_protocol::Response;
use forge_protocol::StatusResult;
use forge_protocol::Workspace;
use forge_protocol::WorkspaceParams;
use forge_protocol::WorkspaceState;
use forge_protocol::codes;
use forge_protocol::events;
use forge_protocol::methods;
use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncBufReadExt;
use tokio::io::AsyncRead;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWrite;
use tokio::io::AsyncWriteExt;
use tokio::io::BufReader;
use tokio::sync::Notify;
use tokio::sync::broadcast;
use tokio::sync::mpsc;

use crate::config::Config;

/// The longest message accepted from a frontend.
const MAX_LINE: u64 = 1 << 20;

pub struct Service {
    started: Instant,
    workspaces: Mutex<Vec<Workspace>>,
    /// Notifications, already serialized, for every client past `hello`.
    events: broadcast::Sender<String>,
    shutdown: Notify,
    /// How long each step of a simulated sync takes.
    step: Duration,
}

impl Service {
    pub fn new(config: Config, step: Duration) -> Arc<Service> {
        let workspaces = config
            .workspaces
            .into_iter()
            .enumerate()
            .map(|(index, workspace)| Workspace {
                id: format!("w{}", index + 1),
                name: workspace.name,
                path: workspace.path,
                remote: workspace.remote,
                state: WorkspaceState::Unknown,
                autosync: workspace.autosync,
            })
            .collect();
        Arc::new(Service {
            started: Instant::now(),
            workspaces: Mutex::new(workspaces),
            events: broadcast::channel(256).0,
            shutdown: Notify::new(),
            step,
        })
    }

    /// Resolves once a client has asked the service to stop.
    pub async fn stopped(&self) {
        self.shutdown.notified().await;
    }

    fn workspaces(&self) -> Vec<Workspace> {
        self.workspaces.lock().unwrap().clone()
    }

    fn notify(&self, method: &str, params: impl serde::Serialize) {
        let line = serde_json::to_string(&Notification::new(method, params)).expect("notifications serialize");
        // No receivers is fine: nobody is listening.
        let _ = self.events.send(line);
    }

    fn set_state(&self, id: &str, state: WorkspaceState) {
        let list = {
            let mut workspaces = self.workspaces.lock().unwrap();
            if let Some(workspace) = workspaces.iter_mut().find(|w| w.id == id) {
                workspace.state = state;
            }
            workspaces.clone()
        };
        self.notify(events::WORKSPACES, list);
    }

    /// Answers one request. `hello` is handled by the connection.
    fn handle(self: &Arc<Self>, request: &Request) -> Result<Value, (i64, String)> {
        match request.method.as_str() {
            methods::STATUS => Ok(json!(StatusResult {
                workspaces: self.workspaces(),
                uptime_s: self.started.elapsed().as_secs(),
            })),
            methods::SYNC_NOW => {
                let params: WorkspaceParams = serde_json::from_value(request.params.clone())
                    .map_err(|error| (codes::INVALID_PARAMS, error.to_string()))?;
                self.start_sync(&params.workspace)?;
                Ok(json!({}))
            }
            methods::SHUTDOWN => {
                tracing::info!("shutdown requested");
                self.shutdown.notify_one();
                Ok(json!({}))
            }
            other => Err((codes::METHOD_NOT_FOUND, format!("no method {other}"))),
        }
    }

    fn start_sync(self: &Arc<Self>, id: &str) -> Result<(), (i64, String)> {
        {
            let mut workspaces = self.workspaces.lock().unwrap();
            let workspace = workspaces
                .iter_mut()
                .find(|w| w.id == id)
                .ok_or_else(|| (codes::NO_SUCH_WORKSPACE, format!("no workspace {id}")))?;
            if workspace.state == WorkspaceState::Syncing {
                return Err((codes::BUSY, format!("{} is already syncing", workspace.name)));
            }
            workspace.state = WorkspaceState::Syncing;
        }
        self.notify(events::WORKSPACES, self.workspaces());
        let service = Arc::clone(self);
        let id = id.to_owned();
        tokio::spawn(async move { service.simulate_sync(id).await });
        Ok(())
    }

    async fn simulate_sync(self: Arc<Self>, id: String) {
        let activity = |phase, progress, message: &str| Activity {
            workspace: id.clone(),
            kind: "sync".into(),
            phase,
            progress,
            message: message.into(),
        };
        self.notify(events::ACTIVITY, activity(Phase::Started, Some(0.0), "connecting"));
        for step in 1..=4u8 {
            tokio::time::sleep(self.step).await;
            let progress = f32::from(step) / 4.0;
            self.notify(events::ACTIVITY, activity(Phase::Running, Some(progress), "fetching"));
        }
        self.notify(events::ACTIVITY, activity(Phase::Finished, Some(1.0), "up to date"));
        self.set_state(&id, WorkspaceState::Idle);
    }

    /// Serves one frontend until it disconnects.
    pub async fn serve<S>(self: Arc<Self>, stream: S)
    where
        S: AsyncRead + AsyncWrite + Send + 'static,
    {
        let (read, mut write) = tokio::io::split(stream);
        let (out, mut outgoing) = mpsc::channel::<String>(64);
        let writer = tokio::spawn(async move {
            while let Some(mut line) = outgoing.recv().await {
                line.push('\n');
                if write.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
            }
        });

        let mut reader = BufReader::new(read);
        let mut greeted = false;
        let mut forwarder = None;
        loop {
            let mut buffer = Vec::new();
            let read = (&mut reader).take(MAX_LINE + 1).read_until(b'\n', &mut buffer).await;
            match read {
                Ok(0) | Err(_) => break,
                Ok(_) if buffer.last() != Some(&b'\n') && buffer.len() as u64 > MAX_LINE => {
                    let _ = out.send(reply(Response::err(Value::Null, codes::INVALID_REQUEST, "message too long"))).await;
                    break;
                }
                Ok(_) => {}
            }
            let request: Request = match serde_json::from_slice(&buffer) {
                Ok(request) => request,
                Err(error) => {
                    let _ = out.send(reply(Response::err(Value::Null, codes::PARSE_ERROR, error.to_string()))).await;
                    continue;
                }
            };
            let id = request.id.clone();
            let response = if request.jsonrpc != "2.0" {
                Response::err(id, codes::INVALID_REQUEST, "jsonrpc must be \"2.0\"")
            } else if request.method == methods::HELLO {
                match self.hello(&request) {
                    Ok(result) => {
                        if !greeted {
                            greeted = true;
                            forwarder = Some(forward_events(self.events.subscribe(), out.clone()));
                        }
                        Response::ok(id, result)
                    }
                    Err((code, message)) => Response::err(id, code, message),
                }
            } else if !greeted {
                Response::err(id, codes::HELLO_FIRST, "send hello first")
            } else {
                match self.handle(&request) {
                    Ok(result) => Response::ok(id, result),
                    Err((code, message)) => Response::err(id, code, message),
                }
            };
            if out.send(reply(response)).await.is_err() {
                break;
            }
        }
        if let Some(forwarder) = forwarder {
            forwarder.abort();
        }
        drop(out);
        let _ = writer.await;
    }

    fn hello(&self, request: &Request) -> Result<Value, (i64, String)> {
        let params: HelloParams =
            serde_json::from_value(request.params.clone()).map_err(|error| (codes::INVALID_PARAMS, error.to_string()))?;
        if params.protocol != PROTOCOL_VERSION {
            return Err((
                codes::UNSUPPORTED_PROTOCOL,
                format!("this service speaks protocol {PROTOCOL_VERSION}, not {}", params.protocol),
            ));
        }
        tracing::info!(client = %params.client, "client connected");
        Ok(json!(HelloResult {
            protocol: PROTOCOL_VERSION,
            service: format!("forge-service {} (stub)", env!("CARGO_PKG_VERSION")),
            pid: std::process::id(),
        }))
    }
}

fn reply(response: Response) -> String {
    serde_json::to_string(&response).expect("responses serialize")
}

fn forward_events(mut events: broadcast::Receiver<String>, out: mpsc::Sender<String>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            match events.recv().await {
                Ok(line) => {
                    if out.send(line).await.is_err() {
                        break;
                    }
                }
                // A client too slow to keep up misses events; the next `workspaces` event
                // or a `status` call brings it back in line.
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    tracing::warn!(skipped, "a client fell behind on events");
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use tokio::io::DuplexStream;
    use tokio::io::Lines;

    use super::*;
    use crate::config::WorkspaceConfig;

    struct Client {
        lines: Lines<BufReader<tokio::io::ReadHalf<DuplexStream>>>,
        write: tokio::io::WriteHalf<DuplexStream>,
        next_id: u64,
    }

    impl Client {
        fn connect(service: &Arc<Service>) -> Client {
            let (ours, theirs) = tokio::io::duplex(1 << 16);
            tokio::spawn(Arc::clone(service).serve(theirs));
            let (read, write) = tokio::io::split(ours);
            Client { lines: BufReader::new(read).lines(), write, next_id: 1 }
        }

        async fn send(&mut self, method: &str, params: Value) -> u64 {
            let id = self.next_id;
            self.next_id += 1;
            let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
            self.write.write_all(format!("{line}\n").as_bytes()).await.unwrap();
            id
        }

        async fn next(&mut self) -> Value {
            let line = tokio::time::timeout(Duration::from_secs(5), self.lines.next_line())
                .await
                .expect("a message within 5 s")
                .unwrap()
                .expect("the connection stays open");
            serde_json::from_str(&line).unwrap()
        }

        /// The response to `id`, skipping notifications.
        async fn response(&mut self, id: u64) -> Value {
            loop {
                let message = self.next().await;
                if message["id"] == json!(id) {
                    return message;
                }
            }
        }

        async fn call(&mut self, method: &str, params: Value) -> Value {
            let id = self.send(method, params).await;
            self.response(id).await
        }

        async fn hello(&mut self) -> Value {
            self.call(methods::HELLO, json!({"protocol": PROTOCOL_VERSION, "client": "test"})).await
        }
    }

    fn service() -> Arc<Service> {
        let config = Config {
            workspaces: vec![WorkspaceConfig {
                name: "game".into(),
                path: "/w/game".into(),
                remote: "lore://h/me/game".into(),
                autosync: Default::default(),
            }],
        };
        Service::new(config, Duration::from_millis(5))
    }

    #[tokio::test]
    async fn hello_comes_first_and_checks_the_version() {
        let service = service();
        let mut client = Client::connect(&service);
        let early = client.call(methods::STATUS, json!({})).await;
        assert_eq!(early["error"]["code"], json!(codes::HELLO_FIRST));

        let wrong = client.call(methods::HELLO, json!({"protocol": 999, "client": "test"})).await;
        assert_eq!(wrong["error"]["code"], json!(codes::UNSUPPORTED_PROTOCOL));

        let hello = client.hello().await;
        assert_eq!(hello["result"]["protocol"], json!(PROTOCOL_VERSION));
        let status = client.call(methods::STATUS, json!({})).await;
        assert_eq!(status["result"]["workspaces"][0]["name"], "game");
        assert_eq!(status["result"]["workspaces"][0]["state"], "unknown");
    }

    #[tokio::test]
    async fn bad_lines_get_errors_and_the_connection_survives() {
        let service = service();
        let mut client = Client::connect(&service);
        client.write.write_all(b"not json\n").await.unwrap();
        assert_eq!(client.next().await["error"]["code"], json!(codes::PARSE_ERROR));
        client.hello().await;
        let unknown = client.call("frobnicate", json!({})).await;
        assert_eq!(unknown["error"]["code"], json!(codes::METHOD_NOT_FOUND));
    }

    #[tokio::test]
    async fn sync_now_reports_progress_to_every_client() {
        let service = service();
        let mut first = Client::connect(&service);
        let mut second = Client::connect(&service);
        first.hello().await;
        second.hello().await;

        let missing = first.call(methods::SYNC_NOW, json!({"workspace": "nope"})).await;
        assert_eq!(missing["error"]["code"], json!(codes::NO_SUCH_WORKSPACE));

        let started = first.call(methods::SYNC_NOW, json!({"workspace": "w1"})).await;
        assert!(started["result"].is_object(), "{started}");
        let busy = first.call(methods::SYNC_NOW, json!({"workspace": "w1"})).await;
        assert_eq!(busy["error"]["code"], json!(codes::BUSY));

        // The other client sees the whole run, ending idle.
        let mut phases = Vec::new();
        loop {
            let message = second.next().await;
            match message["method"].as_str() {
                Some(events::ACTIVITY) => phases.push(message["params"]["phase"].as_str().unwrap().to_owned()),
                Some(events::WORKSPACES) if message["params"][0]["state"] == "idle" => break,
                _ => {}
            }
        }
        assert_eq!(phases.first().map(String::as_str), Some("started"));
        assert_eq!(phases.last().map(String::as_str), Some("finished"));
        assert_eq!(phases.iter().filter(|phase| *phase == "running").count(), 4);
    }

    #[tokio::test]
    async fn shutdown_wakes_the_service() {
        let service = service();
        let mut client = Client::connect(&service);
        client.hello().await;
        let stopped = tokio::spawn({
            let service = Arc::clone(&service);
            async move { service.stopped().await }
        });
        tokio::task::yield_now().await;
        client.call(methods::SHUTDOWN, json!({})).await;
        tokio::time::timeout(Duration::from_secs(5), stopped).await.unwrap().unwrap();
    }
}
