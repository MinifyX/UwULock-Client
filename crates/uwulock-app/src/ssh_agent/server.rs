//! The socket (Linux, macOS) or named pipe (Windows) and what happens on
//! one connection: frames in, answers out. Asking the person and the keys
//! are behind [`Backend`]: the app's ([`AppBackend`]) in UwULock, a test
//! one in the tests, which talk to real `ssh-add`, `ssh-keygen` and `ssh`.

use std::future::Future;
#[cfg(unix)]
use std::path::PathBuf;
use std::sync::Arc;

use crate::App;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{watch, Semaphore};
use uwulock_core::ssh_agent::{self as proto, Purpose, Request, SessionBind};

use super::keys::{Entry, Opened};
use super::peer::Client;
use super::{Ask, Target};

/// Connections served at once; more wait.
const CONNECTIONS: usize = 32;
/// `session-bind`s kept per connection, as OpenSSH's agent.
const BINDS: usize = 16;
/// How long a connection may sit without a request.
const IDLE: std::time::Duration = std::time::Duration::from_secs(10 * 60);
/// How long the rest of a started frame may take.
const FRAME: std::time::Duration = std::time::Duration::from_secs(30);

/// What a connection needs from the rest of the app.
pub(crate) trait Backend: Send + Sync + 'static {
    /// Requests through a forwarded agent are answered.
    fn forwarding(&self) -> bool;
    fn vault_open(&self) -> bool;
    /// Asks to unlock and waits; whether the vault opened.
    fn wait_for_unlock(&self, client: &Client) -> impl Future<Output = bool> + Send;
    /// The keys offered now.
    fn offered(&self) -> impl Future<Output = Vec<Entry>> + Send;
    /// A grant covers it, or the person said yes.
    fn authorize(&self, ask: Ask) -> impl Future<Output = bool> + Send;
    fn private(&self, id: &str) -> Option<Opened>;
}

/// The app itself.
pub(crate) struct AppBackend(pub App);

impl Backend for AppBackend {
    fn forwarding(&self) -> bool {
        self.0.ssh_agent().settings().forwarding
    }

    fn vault_open(&self) -> bool {
        self.0.ssh_agent().vault_open(&self.0)
    }

    fn wait_for_unlock(&self, client: &Client) -> impl Future<Output = bool> + Send {
        let app = self.0.clone();
        let client = client.clone();
        async move { app.ssh_agent().wait_for_unlock(&app, &client).await }
    }

    fn offered(&self) -> impl Future<Output = Vec<Entry>> + Send {
        let app = self.0.clone();
        async move { app.ssh_agent().offered(&app).await }
    }

    fn authorize(&self, ask: Ask) -> impl Future<Output = bool> + Send {
        let app = self.0.clone();
        async move { app.ssh_agent().authorize(&app, ask).await }
    }

    fn private(&self, id: &str) -> Option<Opened> {
        super::keys::private_of(self.0.vault(), id)
    }
}

/// The agent while it runs.
pub(crate) struct Running {
    pub path: String,
    stop: watch::Sender<bool>,
    #[cfg(unix)]
    socket: PathBuf,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.socket);
    }
}

// ── Where ──────────────────────────────────────────────────

/// Where the socket goes: `$XDG_RUNTIME_DIR/uwulock/agent.sock` on Linux (a
/// folder only this user can open), the app's data folder on macOS, a pipe
/// named after the user on Windows.
pub(crate) fn address(app: &App) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
            .unwrap_or_else(|| app.ssh_agent().data_dir.clone());
        Some(path_text(runtime.join("uwulock").join("agent.sock")))
    }
    #[cfg(target_os = "macos")]
    {
        Some(path_text(app.ssh_agent().data_dir.join("agent.sock")))
    }
    #[cfg(windows)]
    {
        // Named by the user's SID: unique per account, nothing to collapse.
        let _ = app;
        let sid = super::pipe::my_sid()?;
        Some(format!(r"\\.\pipe\uwulock-ssh-agent-{sid}"))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = app;
        None
    }
}

#[cfg(unix)]
fn path_text(path: PathBuf) -> String {
    path.to_string_lossy().into_owned()
}

// ── Starting ───────────────────────────────────────────────

pub(crate) fn start(app: &App) -> Result<Running, String> {
    let path = address(app).ok_or("not on this system")?;
    let backend = Arc::new(AppBackend(app.clone()));
    listen(backend, path)
}

/// Opens the socket or pipe at `path` and serves it until the [`Running`]
/// is dropped.
pub(crate) fn listen<B: Backend>(backend: Arc<B>, path: String) -> Result<Running, String> {
    let (stop, stopped) = watch::channel(false);
    #[cfg(unix)]
    {
        let socket = PathBuf::from(&path);
        let listener = bind_unix(&socket)?;
        crate::runtime::spawn(accept_unix(backend, listener, stopped));
        Ok(Running { path, stop, socket })
    }
    #[cfg(windows)]
    {
        // Tokio's pipe needs a runtime to register with; the app calls this
        // from its setup and from settings commands, outside any.
        let _runtime = crate::runtime::current().enter();
        let only_me = super::pipe::OnlyMe::new()?;
        // Someone else holding the name gets refused here rather than
        // served: SSH_AUTH_SOCK would point at their pipe.
        let first = only_me
            .create(&path, true)
            .map_err(|e| format!("couldn't open {path} (another program may hold it): {e}"))?;
        crate::runtime::spawn(accept_pipe(backend, path.clone(), only_me, first, stopped));
        Ok(Running { path, stop })
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (backend, stop, stopped);
        Err("not on this system".into())
    }
}

#[cfg(unix)]
fn bind_unix(socket: &std::path::Path) -> Result<std::os::unix::net::UnixListener, String> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    // sun_path holds 104 bytes on macOS, 108 on Linux.
    if socket.as_os_str().len() > 100 {
        return Err(format!(
            "the socket's path is too long: {}",
            socket.display()
        ));
    }
    let dir = socket.parent().ok_or("no folder for the socket")?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| format!("couldn't make {}: {e}", dir.display()))?;
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    if socket.exists() {
        // Another UwULock answering there keeps its socket.
        if std::os::unix::net::UnixStream::connect(socket).is_ok() {
            return Err("another UwULock already runs an agent there".into());
        }
        std::fs::remove_file(socket).map_err(|e| format!("couldn't remove the old socket: {e}"))?;
    }
    let listener = std::os::unix::net::UnixListener::bind(socket)
        .map_err(|e| format!("couldn't open {}: {e}", socket.display()))?;
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("couldn't protect the socket: {e}"))?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    Ok(listener)
}

#[cfg(unix)]
fn my_uid() -> Option<u32> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata("/proc/self").ok().map(|m| m.uid())
    }
    #[cfg(target_os = "macos")]
    {
        // SAFETY: getuid can't fail.
        Some(unsafe { libc::getuid() })
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    None
}

#[cfg(unix)]
async fn accept_unix<B: Backend>(
    backend: Arc<B>,
    listener: std::os::unix::net::UnixListener,
    mut stopped: watch::Receiver<bool>,
) {
    let listener = match tokio::net::UnixListener::from_std(listener) {
        Ok(listener) => listener,
        Err(error) => {
            tracing::warn!(%error, "SSH agent: the socket didn't open");
            return;
        }
    };
    let limit = Arc::new(Semaphore::new(CONNECTIONS));
    let me = my_uid();
    loop {
        let accepted = tokio::select! {
            accepted = listener.accept() => accepted,
            _ = stopped.changed() => return,
        };
        let Ok((stream, _)) = accepted else {
            continue;
        };
        let Ok(cred) = stream.peer_cred() else {
            continue;
        };
        // Only this user. The socket's 0600 should already see to that.
        if me.is_none_or(|me| cred.uid() != me) {
            tracing::warn!(uid = cred.uid(), "SSH agent: another user knocked");
            continue;
        }
        let pid = cred.pid().and_then(|p| u32::try_from(p).ok());
        let permit = tokio::select! {
            permit = limit.clone().acquire_owned() => permit,
            _ = stopped.changed() => return,
        };
        let Ok(permit) = permit else {
            return;
        };
        let backend = backend.clone();
        let stopped = stopped.clone();
        crate::runtime::spawn(async move {
            let client =
                tokio::task::spawn_blocking(move || pid.map(client_of).unwrap_or_default())
                    .await
                    .unwrap_or_default();
            serve(&*backend, stream, client, stopped).await;
            drop(permit);
        });
    }
}

#[cfg(windows)]
async fn accept_pipe<B: Backend>(
    backend: Arc<B>,
    path: String,
    only_me: super::pipe::OnlyMe,
    mut server: tokio::net::windows::named_pipe::NamedPipeServer,
    mut stopped: watch::Receiver<bool>,
) {
    let limit = Arc::new(Semaphore::new(CONNECTIONS));
    loop {
        let connected = tokio::select! {
            connected = server.connect() => connected,
            _ = stopped.changed() => return,
        };
        // A new instance either way: after a failed connect (a client that
        // left at once) the old one would fail again forever.
        let next = match only_me.create(&path, false) {
            Ok(next) => next,
            Err(error) => {
                tracing::warn!(%error, "SSH agent: the next pipe didn't open");
                return;
            }
        };
        let pipe = std::mem::replace(&mut server, next);
        if connected.is_err() {
            continue;
        }
        let Ok(pid) = only_me.client(&pipe) else {
            tracing::warn!("SSH agent: another user knocked");
            continue;
        };
        let permit = tokio::select! {
            permit = limit.clone().acquire_owned() => permit,
            _ = stopped.changed() => return,
        };
        let Ok(permit) = permit else {
            return;
        };
        let backend = backend.clone();
        let stopped = stopped.clone();
        crate::runtime::spawn(async move {
            let client =
                tokio::task::spawn_blocking(move || pid.map(client_of).unwrap_or_default())
                    .await
                    .unwrap_or_default();
            serve(&*backend, pipe, client, stopped).await;
            drop(permit);
        });
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn client_of(pid: u32) -> Client {
    super::peer::client_of(pid)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn client_of(_pid: u32) -> Client {
    Client::default()
}

// ── One connection ─────────────────────────────────────────

/// What a connection learned so far.
#[derive(Default)]
struct Connection {
    binds: Vec<SessionBind>,
}

impl Connection {
    /// The request comes through a forwarded agent.
    fn forwarded(&self) -> bool {
        self.binds.iter().any(|b| b.forwarding)
    }
}

async fn serve<B: Backend, S: AsyncRead + AsyncWrite + Unpin>(
    backend: &B,
    mut stream: S,
    client: Client,
    mut stopped: watch::Receiver<bool>,
) {
    let mut connection = Connection::default();
    loop {
        let mut head = [0u8; 4];
        let read = tokio::select! {
            read = tokio::time::timeout(IDLE, stream.read_exact(&mut head)) => read,
            _ = stopped.changed() => return,
        };
        if !matches!(read, Ok(Ok(_))) {
            return;
        }
        let Some(len) = proto::frame_len(head) else {
            return;
        };
        let mut body = vec![0u8; len];
        // A frame that was started must arrive soon: a client sending half of
        // one would otherwise hold its connection slot forever.
        if !matches!(
            tokio::time::timeout(FRAME, stream.read_exact(&mut body)).await,
            Ok(Ok(_))
        ) {
            return;
        }
        let answer = match Request::parse(&body) {
            Ok(request) => answer(backend, &mut connection, &client, request).await,
            // Something malformed ends the connection, as OpenSSH's agent does.
            Err(_) => return,
        };
        if *stopped.borrow() || stream.write_all(&answer).await.is_err() {
            return;
        }
    }
}

async fn answer<B: Backend>(
    backend: &B,
    connection: &mut Connection,
    client: &Client,
    request: Request,
) -> Vec<u8> {
    match request {
        Request::Identities => {
            if connection.forwarded() && !backend.forwarding() {
                return proto::identities(&[]);
            }
            // Locked: a notice asks to unlock, and the list waits for it.
            if !backend.vault_open() && !backend.wait_for_unlock(client).await {
                return proto::identities(&[]);
            }
            let list = backend.offered().await;
            proto::identities(
                &list
                    .into_iter()
                    .map(|key| proto::Identity {
                        key: key.blob,
                        comment: key.name,
                    })
                    .collect::<Vec<_>>(),
            )
        }
        Request::SessionBind(bind) => {
            if connection.binds.len() >= BINDS || bind.verify().is_err() {
                return proto::failure();
            }
            connection.binds.push(bind);
            proto::success()
        }
        Request::Sign { key, data, flags } => {
            match sign(backend, connection, client, key, data, flags).await {
                Some(signature) => proto::signed(&signature),
                None => proto::failure(),
            }
        }
        Request::Extension(_) | Request::Other(_) => proto::failure(),
    }
}

/// What a sign request is for, checked against the connection's binds.
/// `None` refuses it.
fn target_of(connection: &Connection, data: &[u8]) -> Option<Target> {
    Some(match Purpose::of(data) {
        Purpose::Login {
            session_id,
            user,
            host_key,
        } => {
            // A login through a bound connection must be for the session
            // that was bound last (OpenSSH's agent checks the same).
            let last = connection.binds.last();
            if last.is_some_and(|bind| bind.session_id != session_id) {
                tracing::warn!("SSH agent: a login for a session that wasn't bound");
                return None;
            }
            // The host key is vouched for only by a bind whose signature
            // was checked; the host-bound login's own field is the
            // client's word.
            let (host_key, verified) = match (host_key, last) {
                (Some(claimed), Some(bind)) => {
                    let same = claimed == bind.host_key;
                    (Some(claimed), same)
                }
                (Some(claimed), None) => (Some(claimed), false),
                (None, Some(bind)) => (Some(bind.host_key.clone()), true),
                (None, None) => (None, false),
            };
            Target::Login {
                user,
                host_fingerprint: host_key.as_deref().and_then(proto::fingerprint_of_blob),
                verified,
            }
        }
        Purpose::Sshsig { namespace } => Target::Signature { namespace },
        Purpose::Other => Target::Other,
    })
}

async fn sign<B: Backend>(
    backend: &B,
    connection: &Connection,
    client: &Client,
    key: Vec<u8>,
    data: Vec<u8>,
    flags: u32,
) -> Option<Vec<u8>> {
    let forwarded = connection.forwarded();
    if forwarded && !backend.forwarding() {
        tracing::info!("SSH agent: refused a request through a forwarded agent");
        return None;
    }
    let target = target_of(connection, &data)?;
    if !backend.vault_open() && !backend.wait_for_unlock(client).await {
        return None;
    }
    let entry = backend
        .offered()
        .await
        .into_iter()
        .find(|entry| entry.blob == key)?;
    let ask = Ask {
        key: entry.clone(),
        target,
        forwarded,
        client: client.clone(),
    };
    if !backend.authorize(ask).await {
        return None;
    }
    let opened = backend.private(&entry.id)?;
    let signed = tokio::task::spawn_blocking(move || {
        let key = proto::open_key(
            &opened.text,
            opened.passphrase.as_deref().map(String::as_str),
        )?;
        proto::sign(&key, &data, flags)
    })
    .await
    .ok()?;
    match signed {
        Ok(signature) => Some(signature),
        Err(error) => {
            tracing::warn!(%error, key = %entry.fingerprint, "SSH agent: signing failed");
            None
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
