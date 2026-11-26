use std::{
    collections::HashMap,
    env,
    io::{Read, Write},
    net::{IpAddr, SocketAddr, TcpStream},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use axum::{
    Router,
    extract::{
        ConnectInfo, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use tokio::{signal, sync::watch, time};
use tower_http::{services::ServeDir, set_header::SetResponseHeaderLayer};

// The total is broadcast at most once per tick and saved every SAVE_EVERY ticks.
const TICK: Duration = Duration::from_millis(100);
const SAVE_EVERY: u32 = 10;
const HEARTBEAT: Duration = Duration::from_secs(30);

const PRESSES_PER_SECOND: f64 = 20.0;
const MAX_CONNECTIONS: usize = 1000;
const MAX_CONNECTIONS_PER_IP: usize = 10;

const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
                   img-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

struct AppState {
    count: AtomicU64,
    total: watch::Sender<u64>,
    origins: Vec<String>,
    connections: AtomicUsize,
    clients: Mutex<HashMap<IpAddr, Client>>,
}

struct Client {
    connections: usize,
    tokens: f64,
    refilled: Instant,
}

impl Client {
    fn refill(&mut self, now: Instant) {
        let elapsed = now.duration_since(self.refilled).as_secs_f64();
        self.tokens = (self.tokens + elapsed * PRESSES_PER_SECOND).min(PRESSES_PER_SECOND);
        self.refilled = now;
    }
}

impl AppState {
    fn connect(self: &Arc<Self>, ip: IpAddr) -> Option<Connection> {
        let mut clients = self.clients.lock().unwrap();
        if self.connections.load(Ordering::Relaxed) >= MAX_CONNECTIONS {
            return None;
        }
        let client = clients.entry(ip).or_insert_with(|| Client {
            connections: 0,
            tokens: PRESSES_PER_SECOND,
            refilled: Instant::now(),
        });
        if client.connections >= MAX_CONNECTIONS_PER_IP {
            return None;
        }
        client.connections += 1;
        self.connections.fetch_add(1, Ordering::Relaxed);
        Some(Connection { state: self.clone(), ip })
    }

    fn press(&self, ip: IpAddr) {
        let mut clients = self.clients.lock().unwrap();
        let Some(client) = clients.get_mut(&ip) else { return };
        client.refill(Instant::now());
        if client.tokens >= 1.0 {
            client.tokens -= 1.0;
            self.count.fetch_add(1, Ordering::Relaxed);
        }
    }

    // Keeps a client's bucket until it has refilled, so reconnecting doesn't reset the limit.
    fn prune(&self) {
        let now = Instant::now();
        self.clients.lock().unwrap().retain(|_, client| {
            client.refill(now);
            client.connections > 0 || client.tokens < PRESSES_PER_SECOND
        });
    }
}

// Releases the connection slots when dropped, including when an upgrade never completes.
struct Connection {
    state: Arc<AppState>,
    ip: IpAddr,
}

impl Drop for Connection {
    fn drop(&mut self) {
        let mut clients = self.state.clients.lock().unwrap();
        if let Some(client) = clients.get_mut(&self.ip) {
            client.connections -= 1;
        }
        self.state.connections.fetch_sub(1, Ordering::Relaxed);
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let port: u16 = match env::var("PORT").map(|port| port.parse()) {
        Ok(Ok(port)) => port,
        Err(_) => 3000,
        Ok(Err(_)) => {
            eprintln!("PORT must be a port number");
            return ExitCode::FAILURE;
        }
    };

    if env::args().nth(1).as_deref() == Some("healthcheck") {
        return healthcheck(port);
    }

    tracing_subscriber::fmt().init();
    match run(port).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(port: u16) -> Result<(), Box<dyn std::error::Error>> {
    let data_dir = PathBuf::from(env::var("DATA_DIR").unwrap_or_else(|_| "data".into()));
    let public_dir = env::var("PUBLIC_DIR").unwrap_or_else(|_| "public".into());
    let origins = env::var("ALLOWED_ORIGINS")
        .unwrap_or_else(|_| "https://counter.chickensplash.dpdns.org".into())
        .split(',')
        .map(|origin| origin.trim().to_owned())
        .filter(|origin| !origin.is_empty())
        .collect();

    tokio::fs::create_dir_all(&data_dir).await?;
    let path = data_dir.join("count");
    let count = load(&path).await?;
    tracing::info!("loaded count {count}");

    let state = Arc::new(AppState {
        count: AtomicU64::new(count),
        total: watch::Sender::new(count),
        origins,
        connections: AtomicUsize::new(0),
        clients: Mutex::new(HashMap::new()),
    });
    tokio::spawn(tick(state.clone(), path.clone()));

    let app = Router::new()
        .route("/ws", get(ws))
        .route("/healthz", get(|| async { "ok" }))
        .fallback_service(ServeDir::new(public_dir))
        .layer(header_layer(header::CONTENT_SECURITY_POLICY, CSP))
        .layer(header_layer(header::X_CONTENT_TYPE_OPTIONS, "nosniff"))
        .layer(header_layer(header::REFERRER_POLICY, "no-referrer"))
        .layer(header_layer(header::CACHE_CONTROL, "no-cache"))
        .with_state(state.clone());

    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port)).await?;
    tracing::info!("listening on {}", listener.local_addr()?);

    // Open WebSockets would hold up a graceful shutdown, so save and exit on the signal instead.
    tokio::select! {
        result = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()) => result?,
        () = shutdown_signal() => tracing::info!("shutting down"),
    }
    save(&path, state.count.load(Ordering::Relaxed)).await?;
    Ok(())
}

fn header_layer(name: HeaderName, value: &'static str) -> SetResponseHeaderLayer<HeaderValue> {
    SetResponseHeaderLayer::if_not_present(name, HeaderValue::from_static(value))
}

async fn ws(
    upgrade: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let origin = headers.get(header::ORIGIN).and_then(|origin| origin.to_str().ok());
    if !origin.is_some_and(|origin| state.origins.iter().any(|allowed| allowed == origin)) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let ip = client_ip(&headers, peer);
    let Some(connection) = state.connect(ip) else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    upgrade
        .max_message_size(64)
        .max_frame_size(64)
        .on_upgrade(move |socket| session(socket, connection))
}

// Only Cloudflare's tunnel can reach the container, so its client IP header is trusted.
fn client_ip(headers: &HeaderMap, peer: SocketAddr) -> IpAddr {
    headers
        .get("cf-connecting-ip")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok())
        .unwrap_or(peer.ip())
}

async fn session(mut socket: WebSocket, connection: Connection) {
    let state = &connection.state;
    let mut total = state.total.subscribe();
    let mut heartbeat = time::interval(HEARTBEAT);
    heartbeat.tick().await;

    let current = state.count.load(Ordering::Relaxed);
    if socket.send(Message::text(current.to_string())).await.is_err() {
        return;
    }
    loop {
        tokio::select! {
            changed = total.changed() => {
                if changed.is_err() {
                    return;
                }
                let value = *total.borrow_and_update();
                if socket.send(Message::text(value.to_string())).await.is_err() {
                    return;
                }
            }
            message = socket.recv() => match message {
                Some(Ok(Message::Text(text))) if text.as_str() == "press" => state.press(connection.ip),
                Some(Ok(Message::Close(_)) | Err(_)) | None => return,
                Some(Ok(_)) => {}
            },
            _ = heartbeat.tick() => {
                if socket.send(Message::Ping(Default::default())).await.is_err() {
                    return;
                }
            }
        }
    }
}

async fn tick(state: Arc<AppState>, path: PathBuf) {
    let mut interval = time::interval(TICK);
    interval.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    let mut saved = state.count.load(Ordering::Relaxed);
    let mut ticks = 0u32;
    loop {
        interval.tick().await;
        let count = state.count.load(Ordering::Relaxed);
        state.total.send_if_modified(|total| {
            let changed = *total != count;
            *total = count;
            changed
        });

        ticks = ticks.wrapping_add(1);
        if ticks % SAVE_EVERY == 0 {
            state.prune();
            if count != saved {
                match save(&path, count).await {
                    Ok(()) => saved = count,
                    Err(error) => tracing::error!("saving count: {error}"),
                }
            }
        }
    }
}

async fn load(path: &Path) -> Result<u64, Box<dyn std::error::Error>> {
    match tokio::fs::read_to_string(path).await {
        Ok(text) => Ok(text
            .trim()
            .parse()
            .map_err(|_| format!("{} does not hold a count", path.display()))?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(error.into()),
    }
}

async fn save(path: &Path, count: u64) -> std::io::Result<()> {
    let temporary = path.with_extension("tmp");
    tokio::fs::write(&temporary, count.to_string()).await?;
    tokio::fs::rename(&temporary, path).await
}

async fn shutdown_signal() {
    let interrupt = signal::ctrl_c();
    let mut terminate = signal::unix::signal(signal::unix::SignalKind::terminate())
        .expect("installing the SIGTERM handler");
    tokio::select! {
        _ = interrupt => {}
        _ = terminate.recv() => {}
    }
}

// The image has no shell or wget, so the binary checks itself for the container healthcheck.
fn healthcheck(port: u16) -> ExitCode {
    let check = || -> std::io::Result<bool> {
        let mut stream = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(3))?;
        stream.set_read_timeout(Some(Duration::from_secs(3)))?;
        stream.write_all(b"GET /healthz HTTP/1.0\r\nHost: localhost\r\n\r\n")?;
        let mut response = String::new();
        stream.read_to_string(&mut response)?;
        Ok(response.starts_with("HTTP/1.1 200") || response.starts_with("HTTP/1.0 200"))
    };
    match check() {
        Ok(true) => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}
