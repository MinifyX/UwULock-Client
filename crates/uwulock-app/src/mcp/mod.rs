//! UwULock as an MCP server (Model Context Protocol, 2025-06-18) for AI
//! assistants on this computer: Claude Desktop, Claude Code, local agents.
//! Contract: docs/mcp.md.
//!
//! Off until switched on in the settings. Then UwULock answers Streamable
//! HTTP on `http://127.0.0.1:<port>/mcp` (never another address) to whoever
//! shows the token as `Authorization: Bearer …`. The token is random, kept
//! in `mcp-token` (readable by this user only) and made anew on request;
//! switching off stops the listener at once. Clients that only speak stdio
//! run the app itself as `UwULock mcp` ([`bridge`]).
//!
//! - Counts and search results never carry a username, a password, a note,
//!   a code or a custom field. Those come one at a time, each only after the
//!   person said yes in UwULock ([`rpc`]); so do writes.
//! - Only the personal vault: no organisation's item, none with the master
//!   password re-prompt, nothing in the trash, no canary.
//! - Asking doesn't count as activity: an assistant never keeps the vault
//!   open. A request from a browser (it has an `Origin`) or for another host
//!   name (DNS rebinding) is turned away before the token is looked at.
//! - The bridge never sends the token itself: it signs each request
//!   ([`SIGNED`]) and only trusts an answer signed back, so whatever else
//!   might hold the port while UwULock is closed learns nothing usable.

pub mod bridge;
mod rpc;

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Semaphore;
use zeroize::Zeroizing;

use crate::vault::{Failure, Result};
use crate::App;

pub use rpc::{Answer, RequestView, Status};

/// Where UwULock listens unless `mcp.json` says otherwise.
pub const DEFAULT_PORT: u16 = 8748;
const SETTINGS: &str = "mcp.json";
const TOKEN: &str = "mcp-token";
/// What the earlier loopback link (before MCP) left behind: deleted on start.
const LEFTOVERS: [&str; 2] = ["mello.json", "mello-token"];
/// The path the server answers on.
pub const PATH: &str = "/mcp";
/// The most a request head may be, request line and headers.
const MAX_HEAD: usize = 8 * 1024;
/// The most a request body (one JSON-RPC message) may be.
const MAX_BODY: usize = 64 * 1024;
/// How long a connection may take to send its request (all of it: on loopback
/// that takes no time, so an idle connection gives up its place soon).
const READ_FOR: Duration = Duration::from_secs(2);
/// Connections read (not yet let in) at the same time; more wait for their turn.
const READING: usize = 32;
/// Let-in requests answered at the same time; more wait for their turn. Each
/// question to the person holds one, so [`rpc::MAX_PENDING`] stays below.
const AT_ONCE: usize = 8;
/// The bridge's `Authorization` scheme: `UwULock-HMAC <unix time>.<nonce>.<mac>`, the mac
/// being [`sign`]`(token, "request", time, nonce, body)`. The answer carries
/// [`PROOF`]: `sign(token, "reply", "", nonce, body)`.
pub(crate) const SIGNED: &str = "UwULock-HMAC";
pub(crate) const PROOF: &str = "X-UwULock-Proof";
/// How far a signed request's time may be from now, in seconds; its nonce is
/// remembered that long and counts once.
const SIGNED_FOR: u64 = 30;
/// Nonces remembered at most; more signed requests in [`SIGNED_FOR`] are turned away.
const MAX_NONCES: usize = 1024;

/// Kept in `mcp.json` next to the accounts. Nothing secret.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub enabled: bool,
    pub port: u16,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            enabled: false,
            port: DEFAULT_PORT,
        }
    }
}

/// The server as the settings page shows it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerView {
    enabled: bool,
    /// Listening right now.
    running: bool,
    port: u16,
    /// The endpoint: `http://127.0.0.1:<port>/mcp`.
    url: String,
    /// The token to copy into a client; `None` while switched off.
    token: Option<String>,
    /// Why it doesn't listen although switched on.
    problem: Option<String>,
    /// This program's absolute path, for the stdio config
    /// (`{"command": <this>, "args": ["mcp"]}`); `None` when unknown.
    command: Option<String>,
}

/// The server's state: part of the app.
pub(crate) struct Server {
    dir: PathBuf,
    inner: Mutex<Inner>,
    /// Held for a whole switch on or off, so two switches can't interleave and leave a
    /// listener running while the setting says off.
    switching: Mutex<()>,
    pub(crate) asks: rpc::Asks,
    /// Signed requests' nonces with their time: each counts once.
    nonces: Mutex<std::collections::VecDeque<(u64, String)>>,
}

struct Inner {
    settings: Settings,
    token: Option<Arc<Zeroizing<String>>>,
    server: Option<tokio::task::JoinHandle<()>>,
    problem: Option<String>,
}

impl Server {
    pub(crate) fn new(dir: &std::path::Path) -> Server {
        for leftover in LEFTOVERS {
            let _ = std::fs::remove_file(dir.join(leftover));
        }
        let settings = read_settings(dir);
        let token = read_token(dir).map(Arc::new);
        Server {
            dir: dir.to_path_buf(),
            inner: Mutex::new(Inner {
                settings,
                token,
                server: None,
                problem: None,
            }),
            switching: Mutex::new(()),
            asks: rpc::Asks::default(),
            nonces: Mutex::default(),
        }
    }

    /// The token while the server is on; a connection still open after switching off gets
    /// nothing.
    fn token(&self) -> Option<Arc<Zeroizing<String>>> {
        let inner = self.inner.lock();
        inner.token.clone().filter(|_| inner.settings.enabled)
    }

    fn view(&self) -> ServerView {
        let inner = self.inner.lock();
        let on = inner.settings.enabled;
        let port = inner.settings.port;
        ServerView {
            enabled: on,
            running: inner.server.as_ref().is_some_and(|s| !s.is_finished()),
            port,
            url: format!("http://127.0.0.1:{port}{PATH}"),
            token: inner
                .token
                .as_ref()
                .filter(|_| on)
                .map(|t| t.as_str().to_string()),
            problem: inner.problem.clone().filter(|_| on),
            command: command(),
        }
    }

    fn save_settings(&self, settings: &Settings) -> Result<()> {
        let text = serde_json::to_vec_pretty(settings).expect("settings serialise");
        std::fs::write(self.dir.join(SETTINGS), text)
            .map_err(|e| Failure::new("io", format!("couldn't save the setting: {e}")))
    }

    fn new_token(&self) -> Result<Arc<Zeroizing<String>>> {
        use rand::RngCore;
        let mut bytes = Zeroizing::new([0u8; 32]);
        rand::rngs::OsRng.fill_bytes(bytes.as_mut());
        let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let token = Zeroizing::new(token);
        write_private(&self.dir.join(TOKEN), token.as_bytes())
            .map_err(|e| Failure::new("io", format!("couldn't keep the token: {e}")))?;
        Ok(Arc::new(token))
    }

    fn stop(&self) {
        if let Some(server) = self.inner.lock().server.take() {
            server.abort();
        }
    }
}

fn read_settings(dir: &std::path::Path) -> Settings {
    std::fs::read(dir.join(SETTINGS))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn read_token(dir: &std::path::Path) -> Option<Zeroizing<String>> {
    let text = Zeroizing::new(std::fs::read_to_string(dir.join(TOKEN)).ok()?);
    Some(Zeroizing::new(text.trim().to_string())).filter(|t| t.len() >= 32)
}

/// What a client starts for the stdio bridge: this program. An AppImage runs from a new
/// mount every time, so its own file is named instead.
fn command() -> Option<String> {
    if let Some(image) = std::env::var_os("APPIMAGE") {
        return Some(image.to_string_lossy().into_owned());
    }
    let exe = std::env::current_exe().ok()?;
    Some(exe.to_string_lossy().into_owned())
}

/// Starts the listener when the settings have it on, and the watch that
/// turns down every open question on a lock.
pub(crate) fn start(app: &App) {
    let mut locks = app.vault().locks();
    let handle = app.clone();
    crate::runtime::spawn(async move {
        while locks.changed().await.is_ok() {
            rpc::on_lock(&handle);
        }
    });
    let _switching = app.mcp().switching.lock();
    if app.mcp().inner.lock().settings.enabled {
        listen(app);
    }
}

/// (Re)binds the listener, keeping why it couldn't.
fn listen(app: &App) {
    let server = app.mcp();
    server.stop();
    let port = server.inner.lock().settings.port;
    let problem = match bind(port) {
        Ok(listener) => {
            let app = app.clone();
            let task = crate::runtime::spawn(async move {
                match tokio::net::TcpListener::from_std(listener) {
                    Ok(listener) => serve(app, listener).await,
                    Err(error) => tracing::warn!(%error, "the MCP server didn't start"),
                }
            });
            server.inner.lock().server = Some(task);
            None
        }
        Err(error) => {
            tracing::warn!(%error, port, "the MCP server couldn't listen");
            Some(format!("Port {port} on 127.0.0.1 isn't free: {error}"))
        }
    };
    server.inner.lock().problem = problem;
}

fn bind(port: u16) -> std::io::Result<std::net::TcpListener> {
    let listener = std::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

impl App {
    pub fn mcp_server(&self) -> ServerView {
        self.mcp().view()
    }

    /// Switches the server on (making a token if there is none) or off. Off forgets the
    /// token: switching on again makes a new one, and every client needs it.
    pub fn set_mcp_server(&self, enabled: bool) -> Result<ServerView> {
        if cfg!(mobile) && enabled {
            return Err(Failure::new(
                "unsupported",
                "The MCP server runs on computers only.",
            ));
        }
        let server = self.mcp();
        let _switching = server.switching.lock();
        let mut settings = server.inner.lock().settings.clone();
        settings.enabled = enabled;
        server.save_settings(&settings)?;
        if enabled && server.token().is_none() {
            let token = server.new_token()?;
            server.inner.lock().token = Some(token);
        }
        server.inner.lock().settings = settings;
        if enabled {
            listen(self);
        } else {
            server.stop();
            rpc::on_lock(self);
            let mut inner = server.inner.lock();
            inner.problem = None;
            inner.token = None;
            drop(inner);
            match std::fs::remove_file(server.dir.join(TOKEN)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(Failure::new(
                        "io",
                        format!("couldn't remove the token: {e}"),
                    ));
                }
                _ => {}
            }
        }
        Ok(server.view())
    }

    /// A new token: every client needs it before it can ask again.
    pub fn mcp_server_renew(&self) -> Result<ServerView> {
        let server = self.mcp();
        let _switching = server.switching.lock();
        // Off means no token at all, on disk or here.
        if !server.inner.lock().settings.enabled {
            return Err(Failure::new("off", "The MCP server is switched off."));
        }
        let token = server.new_token()?;
        server.inner.lock().token = Some(token);
        Ok(server.view())
    }
}

async fn serve(app: App, listener: tokio::net::TcpListener) {
    let reading = Arc::new(Semaphore::new(READING));
    let turns = Arc::new(Semaphore::new(AT_ONCE));
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) => {
                // Out of file handles and the like: don't spin on it.
                tracing::debug!(%error, "the MCP server couldn't accept");
                tokio::time::sleep(Duration::from_millis(250)).await;
                continue;
            }
        };
        if !peer.ip().is_loopback() {
            continue;
        }
        // Who hasn't shown the token only holds a reading place, and only for READ_FOR;
        // questions to the person hold a turn, which only let-in requests get.
        let Ok(read_turn) = reading.clone().acquire_owned().await else {
            return;
        };
        let app = app.clone();
        let turns = turns.clone();
        tokio::spawn(async move {
            let port = stream.local_addr().map(|a| a.port()).unwrap_or_default();
            answer_on(app, stream, port, read_turn, turns).await;
        });
    }
}

async fn answer_on(
    app: App,
    mut stream: tokio::net::TcpStream,
    port: u16,
    read_turn: tokio::sync::OwnedSemaphorePermit,
    turns: Arc<Semaphore>,
) {
    let token = app.mcp().token();
    let token = token.as_deref().map(|t| t.as_str());
    let read = read_request(&mut stream, port, token);
    let request = match tokio::time::timeout(READ_FOR, read).await {
        Ok(request) => request,
        Err(_) => return,
    };
    drop(read_turn);
    let (checked, body) = match request.and_then(|(checked, body)| {
        let fresh = |time, nonce: &str| app.mcp().fresh(time, nonce);
        verify(&checked, &body, token, fresh)?;
        Ok((checked, body))
    }) {
        Ok(request) => request,
        Err(refused) => {
            let _ = stream.write_all(&refused.bytes()).await;
            let _ = stream.shutdown().await;
            return;
        }
    };
    let Ok(_turn) = turns.acquire_owned().await else {
        return;
    };
    let mut reply = {
        let (mut read, _) = stream.split();
        tokio::select! {
            reply = rpc::handle(&app, checked.session.as_deref(), &body) => reply,
            // The caller went away: drop the call, and with it any question it waits for.
            () = closed(&mut read) => return,
        }
    };
    if let (Some(signed), Some(token)) = (&checked.signed, token) {
        reply.prove(token, &signed.nonce);
    }
    let _ = stream.write_all(&reply.bytes()).await;
    let _ = stream.shutdown().await;
}

/// Returns once the peer closed its side (or the connection broke).
async fn closed(read: &mut tokio::net::tcp::ReadHalf<'_>) {
    let mut byte = [0u8; 1];
    while let Ok(1..) = read.read(&mut byte).await {}
}

impl Server {
    /// Whether a signed request's time is near now and its nonce new; remembers it.
    fn fresh(&self, time: u64, nonce: &str) -> bool {
        let now = crate::vault::now();
        if now.abs_diff(time) > SIGNED_FOR {
            return false;
        }
        let mut nonces = self.nonces.lock();
        while nonces
            .front()
            .is_some_and(|(at, _)| now.abs_diff(*at) > SIGNED_FOR)
        {
            nonces.pop_front();
        }
        if nonces.len() >= MAX_NONCES || nonces.iter().any(|(_, n)| n == nonce) {
            return false;
        }
        nonces.push_back((time, nonce.to_string()));
        true
    }
}

/// `HMAC-SHA256(token, "uwulock-mcp <what>\n<time>\n<nonce>\n" + body)` in hex.
pub(crate) fn sign(token: &str, what: &str, time: &str, nonce: &str, body: &[u8]) -> String {
    use hmac::Mac as _;
    let mut mac =
        hmac::Hmac::<sha2::Sha256>::new_from_slice(token.as_bytes()).expect("HMAC takes any key");
    mac.update(format!("uwulock-mcp {what}\n{time}\n{nonce}\n").as_bytes());
    mac.update(body);
    mac.finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A signed request's signature, checked once the body is in: right mac, fresh time,
/// unused nonce. Bearer requests were checked with the head.
fn verify(
    checked: &Checked,
    body: &[u8],
    token: Option<&str>,
    fresh: impl FnOnce(u64, &str) -> bool,
) -> std::result::Result<(), Reply> {
    let Some(signed) = &checked.signed else {
        return Ok(());
    };
    let unauthorized = || Reply::status(401, "Unauthorized");
    let token = token.ok_or_else(unauthorized)?;
    let expected = sign(
        token,
        "request",
        &signed.time.to_string(),
        &signed.nonce,
        body,
    );
    // The mac first, so a stranger can't fill the nonce list.
    if !same(expected.as_bytes(), signed.mac.as_bytes()) || !fresh(signed.time, &signed.nonce) {
        return Err(unauthorized());
    }
    Ok(())
}

/// Reads and checks the head, then the body it announces.
async fn read_request(
    stream: &mut tokio::net::TcpStream,
    port: u16,
    token: Option<&str>,
) -> std::result::Result<(Checked, Zeroizing<Vec<u8>>), Reply> {
    let mut data = Zeroizing::new(Vec::with_capacity(2048));
    let mut buf = [0u8; 4096];
    let end = loop {
        if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break end;
        }
        if data.len() > MAX_HEAD {
            return Err(Reply::status(431, "Request Header Fields Too Large"));
        }
        let n = stream.read(&mut buf).await.map_err(|_| Reply::Nothing)?;
        if n == 0 {
            return Err(Reply::status(400, "Bad Request"));
        }
        data.extend_from_slice(&buf[..n]);
    };
    let checked = check(&data[..end + 4], port, token)?;
    let mut body = Zeroizing::new(data[end + 4..].to_vec());
    while body.len() < checked.length {
        let n = stream.read(&mut buf).await.map_err(|_| Reply::Nothing)?;
        if n == 0 {
            return Err(Reply::status(400, "Bad Request"));
        }
        body.extend_from_slice(&buf[..n]);
    }
    body.truncate(checked.length);
    Ok((checked, body))
}

/// A request head that passed every check.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Checked {
    /// The body's length (`Content-Length`).
    length: usize,
    /// `Mcp-Session-Id`, when sent.
    session: Option<String>,
    /// The bridge's signature, checked once the body is in ([`verify`]).
    signed: Option<Signed>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Signed {
    time: u64,
    nonce: String,
    mac: String,
}

/// What goes back on the connection.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Reply {
    /// Close without a word (the connection broke).
    Nothing,
    Status {
        code: u16,
        reason: &'static str,
        body: Option<Zeroizing<String>>,
        session: Option<String>,
        /// [`PROOF`] for a signed request.
        proof: Option<String>,
    },
}

impl Reply {
    fn status(code: u16, reason: &'static str) -> Reply {
        Reply::Status {
            code,
            reason,
            body: None,
            session: None,
            proof: None,
        }
    }

    fn json(code: u16, body: Zeroizing<String>, session: Option<String>) -> Reply {
        let reason = if code == 200 { "OK" } else { "Bad Request" };
        Reply::Status {
            code,
            reason,
            body: Some(body),
            session,
            proof: None,
        }
    }

    /// Signs the answer to a signed request, so the bridge knows it is UwULock's.
    fn prove(&mut self, token: &str, nonce: &str) {
        if let Reply::Status { body, proof, .. } = self {
            let body = body.as_ref().map_or(&b""[..], |b| b.as_bytes());
            *proof = Some(sign(token, "reply", "", nonce, body));
        }
    }

    fn bytes(&self) -> Zeroizing<Vec<u8>> {
        let Reply::Status {
            code,
            reason,
            body,
            session,
            proof,
        } = self
        else {
            return Zeroizing::new(Vec::new());
        };
        let length = body.as_ref().map_or(0, |b| b.len());
        let mut head = format!(
            "HTTP/1.1 {code} {reason}\r\nConnection: close\r\nCache-Control: no-store\r\n\
             X-Content-Type-Options: nosniff\r\nContent-Length: {length}\r\n"
        );
        match code {
            401 => head.push_str("WWW-Authenticate: Bearer\r\n"),
            405 => head.push_str("Allow: POST\r\n"),
            _ => {}
        }
        if let Some(session) = session {
            head.push_str(&format!("Mcp-Session-Id: {session}\r\n"));
        }
        if let Some(proof) = proof {
            head.push_str(&format!("{PROOF}: {proof}\r\n"));
        }
        if body.is_some() {
            head.push_str("Content-Type: application/json\r\n");
        }
        head.push_str("\r\n");
        let mut bytes = Zeroizing::new(head.into_bytes());
        if let Some(body) = body {
            bytes.extend_from_slice(body.as_bytes());
        }
        bytes
    }
}

/// Checks a request head (up to and with the blank line). Nothing about the
/// vault is looked at here.
pub(crate) fn check(
    head: &[u8],
    port: u16,
    token: Option<&str>,
) -> std::result::Result<Checked, Reply> {
    let bad = || Reply::status(400, "Bad Request");
    let Some(end) = head.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Err(bad());
    };
    let Ok(text) = std::str::from_utf8(&head[..end]) else {
        return Err(bad());
    };
    let mut lines = text.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (first.next(), first.next(), first.next(), first.next())
    else {
        return Err(bad());
    };
    if !version.starts_with("HTTP/1.") {
        return Err(bad());
    }
    let mut host = None;
    let mut authorization = None;
    let mut length = None;
    let mut session = None;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            return Err(bad());
        };
        let value = value.trim();
        let twice = match name.trim().to_ascii_lowercase().as_str() {
            // Browsers send it with every cross-origin request; MCP clients don't.
            "origin" => return Err(Reply::status(403, "Forbidden")),
            // Only `Content-Length` bodies: no chunks, no smuggling.
            "transfer-encoding" => return Err(bad()),
            "host" => host.replace(value).is_some(),
            "authorization" => authorization.replace(value).is_some(),
            "content-length" => length.replace(value).is_some(),
            "mcp-session-id" => session.replace(value).is_some(),
            _ => false,
        };
        if twice {
            return Err(bad());
        }
    }
    let host_ok = host.is_some_and(|host| {
        [format!("127.0.0.1:{port}"), format!("localhost:{port}")]
            .iter()
            .any(|ok| host.eq_ignore_ascii_case(ok))
    });
    if !host_ok {
        return Err(Reply::status(403, "Forbidden"));
    }
    if target != PATH {
        return Err(Reply::status(404, "Not Found"));
    }
    if method != "POST" {
        // No server-sent stream (GET) and no session to end (DELETE).
        return Err(Reply::status(405, "Method Not Allowed"));
    }
    let signed = authorization
        .and_then(|value| value.strip_prefix(SIGNED))
        .and_then(|value| value.strip_prefix(' '))
        .map(|value| {
            let mut parts = value.trim().split('.');
            match (parts.next(), parts.next(), parts.next(), parts.next()) {
                (Some(time), Some(nonce), Some(mac), None)
                    if (16..=64).contains(&nonce.len())
                        && nonce.bytes().all(|b| b.is_ascii_hexdigit()) =>
                {
                    let time = time.parse().map_err(|_| bad())?;
                    Ok(Signed {
                        time,
                        nonce: nonce.to_string(),
                        mac: mac.to_string(),
                    })
                }
                _ => Err(bad()),
            }
        })
        .transpose()?;
    let shown = authorization
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::trim);
    let allowed = match (token, shown) {
        (Some(token), Some(shown)) => same(token.as_bytes(), shown.as_bytes()),
        // Checked with the body ([`verify`]).
        (Some(_), None) => signed.is_some(),
        _ => false,
    };
    if !allowed {
        return Err(Reply::status(401, "Unauthorized"));
    }
    let Some(length) = length else {
        return Err(Reply::status(411, "Length Required"));
    };
    let Ok(length) = length.parse::<usize>() else {
        return Err(bad());
    };
    if length > MAX_BODY {
        return Err(Reply::status(413, "Content Too Large"));
    }
    let session = session
        .filter(|s| s.len() <= 64 && s.bytes().all(|b| b.is_ascii_graphic()))
        .map(str::to_string);
    Ok(Checked {
        length,
        session,
        signed,
    })
}

/// Compares in time that doesn't depend on where they differ.
fn same(a: &[u8], b: &[u8]) -> bool {
    use sha2::{Digest, Sha256};
    let (a, b) = (Sha256::digest(a), Sha256::digest(b));
    a.iter()
        .zip(b.iter())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}

/// Written next to the target and renamed over it, readable by this user
/// only where files have modes.
fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAIRED: &str = "0123456789abcdef0123456789abcdef";

    fn ask(request: &str) -> std::result::Result<Checked, u16> {
        check(request.as_bytes(), 8748, Some(PAIRED)).map_err(|reply| match reply {
            Reply::Status { code, .. } => code,
            Reply::Nothing => 0,
        })
    }

    fn post(extra: &str) -> String {
        format!("POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:8748\r\nContent-Length: 2\r\n{extra}\r\n")
    }

    fn auth() -> String {
        format!("Authorization: Bearer {PAIRED}\r\n")
    }

    #[test]
    fn the_right_token_gets_in() {
        let checked = ask(&post(&format!("{}Mcp-Session-Id: abc\r\n", auth()))).unwrap();
        assert_eq!(
            checked,
            Checked {
                length: 2,
                session: Some("abc".into()),
                signed: None,
            }
        );
    }

    #[test]
    fn a_signed_request_counts_once_and_only_with_the_right_mac() {
        let body = br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
        let now = crate::vault::now();
        let nonce = "00112233445566778899aabbccddeeff";
        let mac = sign(PAIRED, "request", &now.to_string(), nonce, body);
        let checked = ask(&post(&format!(
            "Authorization: {SIGNED} {now}.{nonce}.{mac}\r\n"
        )))
        .unwrap();
        let server = Server::new(&std::env::temp_dir());
        let fresh = |time, nonce: &str| server.fresh(time, nonce);
        assert!(verify(&checked, body, Some(PAIRED), fresh).is_ok());
        // The same again (a replay), another body, another token: no.
        let fresh = |time, nonce: &str| server.fresh(time, nonce);
        assert!(verify(&checked, body, Some(PAIRED), fresh).is_err());
        let fresh = |_, _: &str| true;
        assert!(verify(&checked, b"{}", Some(PAIRED), fresh).is_err());
        let fresh = |_, _: &str| true;
        assert!(verify(&checked, body, Some("another token"), fresh).is_err());
        // Too old.
        let old = now - SIGNED_FOR - 1;
        assert!(!server.fresh(old, "ffeeddccbbaa99887766554433221100"));
        // Malformed, or no token made yet.
        assert_eq!(
            ask(&post(&format!(
                "Authorization: {SIGNED} x.{nonce}.{mac}\r\n"
            ))),
            Err(400)
        );
        assert_eq!(
            ask(&post(&format!(
                "Authorization: {SIGNED} {now}.zz.{mac}\r\n"
            ))),
            Err(400)
        );
        let request = post(&format!("Authorization: {SIGNED} {now}.{nonce}.{mac}\r\n"));
        assert!(check(request.as_bytes(), 8748, None).is_err());
    }

    #[test]
    fn no_or_a_wrong_token_gets_nothing() {
        assert_eq!(ask(&post("")), Err(401));
        assert_eq!(ask(&post("Authorization: Bearer nope\r\n")), Err(401));
        assert_eq!(
            ask(&post(&format!("Authorization: Basic {PAIRED}\r\n"))),
            Err(401)
        );
        // No token made yet: nobody gets in.
        let request = post("Authorization: Bearer \r\n");
        assert!(check(request.as_bytes(), 8748, None).is_err());
    }

    #[test]
    fn browsers_and_other_hosts_are_turned_away() {
        let auth = auth();
        assert_eq!(
            ask(&post(&format!("{auth}Origin: https://site.example\r\n"))),
            Err(403)
        );
        let rebound = format!(
            "POST /mcp HTTP/1.1\r\nHost: evil.example:8748\r\nContent-Length: 2\r\n{auth}\r\n"
        );
        assert_eq!(ask(&rebound), Err(403));
        let no_host = format!("POST /mcp HTTP/1.1\r\nContent-Length: 2\r\n{auth}\r\n");
        assert_eq!(ask(&no_host), Err(403));
        let localhost = format!(
            "POST /mcp HTTP/1.1\r\nHost: localhost:8748\r\nContent-Length: 2\r\n{auth}\r\n"
        );
        assert!(ask(&localhost).is_ok());
    }

    #[test]
    fn only_post_mcp_with_a_length_is_there() {
        let auth = auth();
        let get = format!("GET /mcp HTTP/1.1\r\nHost: 127.0.0.1:8748\r\n{auth}\r\n");
        assert_eq!(ask(&get), Err(405));
        let other = format!("POST /v1/status HTTP/1.1\r\nHost: 127.0.0.1:8748\r\n{auth}\r\n");
        assert_eq!(ask(&other), Err(404));
        let no_length = format!("POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:8748\r\n{auth}\r\n");
        assert_eq!(ask(&no_length), Err(411));
        let huge = format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:8748\r\nContent-Length: 70000\r\n{auth}\r\n"
        );
        assert_eq!(ask(&huge), Err(413));
        assert_eq!(
            ask(&post(&format!("{auth}Transfer-Encoding: chunked\r\n"))),
            Err(400)
        );
        assert_eq!(ask("garbage"), Err(400));
        assert_eq!(ask("POST /mcp\r\n\r\n"), Err(400));
        let twice = format!(
            "{}\r\nAuthorization: Bearer x\r\n\r\n",
            post(&auth).trim_end()
        );
        assert_eq!(ask(&twice), Err(400));
    }

    #[test]
    fn the_old_links_leftovers_go() {
        let dir = std::env::temp_dir().join(format!("uwulock-mcp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        for leftover in LEFTOVERS {
            std::fs::write(dir.join(leftover), "x").unwrap();
        }
        let app = App::new(
            crate::Storage::new(dir.clone()).unwrap(),
            Arc::new(crate::host::NoHost),
        );
        assert!(!app.mcp_server().enabled);
        for leftover in LEFTOVERS {
            assert!(!dir.join(leftover).exists());
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn off_by_default_and_off_forgets_the_token() {
        let dir = std::env::temp_dir().join(format!("uwulock-mcp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        // A port of its own: the default may be taken on the machine running the tests.
        let port = free_port();
        std::fs::write(dir.join(SETTINGS), format!(r#"{{"port":{port}}}"#)).unwrap();
        let app = App::new(
            crate::Storage::new(dir.clone()).unwrap(),
            Arc::new(crate::host::NoHost),
        );
        let off = app.mcp_server();
        assert!(!off.enabled && off.token.is_none());
        assert!(off.command.is_some());

        let on = app.set_mcp_server(true).unwrap();
        assert!(on.enabled && on.problem.is_none(), "{on:?}");
        assert_eq!(on.url, format!("http://127.0.0.1:{port}/mcp"));
        let token = on.token.clone().unwrap();
        assert_eq!(token.len(), 64);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(TOKEN))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o077, 0);
        }

        // Over the wire, on loopback.
        let answer = crate::runtime::block_on(async move {
            let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .unwrap();
            let body = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
            let request = format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\
                 Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut answer = String::new();
            stream.read_to_string(&mut answer).await.unwrap();
            answer
        });
        assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"), "{answer}");
        let body: serde_json::Value =
            serde_json::from_str(answer.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(
            body,
            serde_json::json!({"jsonrpc": "2.0", "id": 1, "result": {}})
        );

        let renewed = app.mcp_server_renew().unwrap();
        assert_ne!(renewed.token, on.token);

        let off = app.set_mcp_server(false).unwrap();
        assert!(!off.enabled && off.token.is_none());
        assert!(!dir.join(TOKEN).exists());
        // No new token while off.
        assert!(app.mcp_server_renew().is_err());
        assert!(!dir.join(TOKEN).exists());
        // Switching on again makes a new token.
        let again = app.set_mcp_server(true).unwrap();
        assert!(again.token.is_some() && again.token != renewed.token);
        app.set_mcp_server(false).unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    pub(super) fn free_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }
}
