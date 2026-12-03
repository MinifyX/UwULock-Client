//! UwULock's own SSH agent (docs/ssh-agent.md): `ssh`, `git` and whatever
//! runs them — Claude Code included — use the vault's SSH keys through
//! `SSH_AUTH_SOCK`, and every signature is confirmed here first.
//!
//! - The private key never leaves Rust: the agent hands out signatures.
//! - Only the account on screen, only while it is open. A request that comes
//!   while the vault is locked waits in a notice until it is unlocked.
//! - Each signature asks the person ([`authorize`]), unless a grant they
//!   gave covers it: this key, this target (server or signature namespace),
//!   the same anchor process (one Claude session, one shell), for 15
//!   minutes. Locking drops every grant.
//! - What the agent does is no activity for auto-lock: a script that calls
//!   `ssh` every minute doesn't keep the vault open.
//!
//! [`server`] is the socket and the protocol loop, [`keys`] what is offered,
//! [`peer`] who asks, [`setup`] the shell line, the environment and the
//! generated ssh config.

// Sockets and pipes only on computers; phones never start the agent.
#![cfg_attr(
    not(any(target_os = "linux", target_os = "macos", windows)),
    allow(dead_code, unused_imports)
)]

mod keys;
mod peer;
#[cfg(windows)]
mod pipe;
mod server;
mod setup;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::oneshot;
use zeroize::Zeroizing;

use crate::vault::{Failure, Result, VaultState};
use keys::{Entry, Server, Source};
use peer::{Anchor, Client};

/// How long a request waits for the person.
const ASK_FOR: Duration = Duration::from_secs(120);
/// Requests waiting at once; more are refused straight away.
const MAX_PENDING: usize = 8;
/// Requests one process may have waiting, so one can't fill the queue.
const MAX_PENDING_EACH: usize = 2;
/// How long "for a while" is.
const GRANT_FOR: Duration = Duration::from_secs(15 * 60);

/// What is switched on, kept in `ssh-agent.json` next to the accounts.
/// Nothing secret.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    #[serde(default)]
    pub enabled: bool,
    /// Answer requests that come through a forwarded agent (`ssh -A`):
    /// always asked, with a warning.
    #[serde(default)]
    pub forwarding: bool,
    /// `SSH_AUTH_SOCK` set for every program of the user ([`setup`]).
    #[serde(default)]
    pub environment: bool,
    /// Fingerprints of keys not offered.
    #[serde(default)]
    pub hidden: Vec<String>,
}

/// What a signature is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Target {
    /// Logging in to a server, as `user`.
    Login {
        user: String,
        /// The server's host key (`SHA256:…`), when the client said
        /// (`session-bind`, or the host-bound login).
        host_fingerprint: Option<String>,
        /// The host key came from a `session-bind` whose signature checked
        /// out. Otherwise the client only claims it: no server name is
        /// looked up and no grant is offered.
        verified: bool,
    },
    /// `ssh-keygen -Y sign`: a file or a Git commit or tag.
    Signature {
        namespace: String,
    },
    Other,
}

impl Target {
    /// What a grant is for: the same user on the same server, or the same
    /// namespace.
    /// `None` when no grant may cover it: a login to a server nobody
    /// vouched for, or data UwULock can't read.
    fn grant_key(&self) -> Option<String> {
        match self {
            Target::Login {
                user,
                host_fingerprint: Some(host),
                verified: true,
            } => Some(format!("login:{user}@{host}")),
            Target::Signature { namespace } => Some(format!("sshsig:{namespace}")),
            _ => None,
        }
    }
}

/// A signature that needs the person's yes.
#[derive(Debug, Clone)]
pub(crate) struct Ask {
    pub key: Entry,
    pub target: Target,
    /// Through a forwarded agent: from another machine.
    pub forwarded: bool,
    pub client: Client,
}

impl Ask {
    /// What a grant for this would be: key, target and anchor, unless one
    /// may not be given.
    fn grant(&self) -> Option<(String, Anchor)> {
        if self.key.reprompt || self.forwarded {
            return None;
        }
        Some((self.target.grant_key()?, self.client.anchor?))
    }
}

/// The process that asked, for the per-process limit.
fn requester(client: &Client) -> Option<u32> {
    client.chain.first().map(|p| p.pid)
}

enum Waiting {
    Sign(Ask),
    /// Something asked while the vault was locked.
    Unlock(Client),
}

struct Pending {
    id: u64,
    waiting: Waiting,
    reply: Option<oneshot::Sender<Answer>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Answer {
    Deny,
    Once,
    Grant,
}

struct Grant {
    id: u64,
    fingerprint: String,
    key_name: String,
    target: String,
    target_label: String,
    anchor: Anchor,
    app: String,
    until: Instant,
}

pub(crate) struct Agent {
    path: PathBuf,
    /// Where the socket goes when there is no runtime folder (Linux) and on macOS.
    #[cfg_attr(not(unix), allow(dead_code))]
    data_dir: PathBuf,
    settings: Mutex<Settings>,
    pending: Mutex<VecDeque<Pending>>,
    next_id: AtomicU64,
    grants: Mutex<Vec<Grant>>,
    running: Mutex<Option<server::Running>>,
    problem: Mutex<Option<String>>,
}

impl Agent {
    pub(crate) fn new(dir: &Path) -> Self {
        let path = dir.join("ssh-agent.json");
        let settings = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Agent {
            path,
            data_dir: dir.to_path_buf(),
            settings: Mutex::new(settings),
            pending: Mutex::new(VecDeque::new()),
            next_id: AtomicU64::new(1),
            grants: Mutex::new(Vec::new()),
            running: Mutex::new(None),
            problem: Mutex::new(None),
        }
    }

    pub(crate) fn settings(&self) -> Settings {
        self.settings.lock().clone()
    }

    fn save(&self, settings: &Settings) -> Result<()> {
        *self.settings.lock() = settings.clone();
        let text = serde_json::to_vec_pretty(settings).expect("settings serialise");
        std::fs::write(&self.path, text)
            .map_err(|e| Failure::new("io", format!("couldn't save the setting: {e}")))
    }

    fn vault_open(&self, app: &AppHandle) -> bool {
        let vault = app.state::<VaultState>();
        vault
            .active_account()
            .is_ok_and(|(id, _)| vault.unlocked.read().contains_key(&id))
    }

    /// The keys offered right now: none while locked, none switched off.
    async fn offered(&self, app: &AppHandle) -> Vec<Entry> {
        let vault = app.state::<VaultState>();
        crate::suite::load_ssh_space(app, &vault).await;
        let hidden = self.settings.lock().hidden.clone();
        keys::all(&vault)
            .into_iter()
            .filter(|key| !hidden.contains(&key.fingerprint))
            .collect()
    }

    fn next(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Waits for the vault to be unlocked, with a notice over the lock
    /// screen. `false` when the person declines or nobody unlocks in time.
    async fn wait_for_unlock(&self, app: &AppHandle, client: &Client) -> bool {
        if self.vault_open(app) {
            return true;
        }
        if app.state::<VaultState>().active_account().is_err() {
            return false;
        }
        let id = {
            let mut pending = self.pending.lock();
            match pending
                .iter()
                .find(|p| matches!(p.waiting, Waiting::Unlock(_)))
            {
                Some(waiting) => waiting.id,
                None => {
                    if pending.len() >= MAX_PENDING {
                        return false;
                    }
                    let id = self.next();
                    pending.push_back(Pending {
                        id,
                        waiting: Waiting::Unlock(client.clone()),
                        reply: None,
                    });
                    id
                }
            }
        };
        changed(app, true);
        let started = Instant::now();
        let open = loop {
            if self.vault_open(app) {
                break true;
            }
            if started.elapsed() > ASK_FOR || !self.pending.lock().iter().any(|p| p.id == id) {
                break false;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        };
        self.pending.lock().retain(|p| p.id != id);
        changed(app, false);
        open
    }

    /// Whether `ask` may be signed: a grant covers it, or the person says
    /// yes.
    async fn authorize(&self, app: &AppHandle, ask: Ask) -> bool {
        let grant = ask.grant();
        if let Some((target, anchor)) = grant.as_ref().filter(|_| self.vault_open(app)) {
            let now = Instant::now();
            let mut grants = self.grants.lock();
            grants.retain(|g| g.until > now);
            if grants.iter().any(|g| {
                g.fingerprint == ask.key.fingerprint && g.target == *target && g.anchor == *anchor
            }) {
                tracing::info!(key = %ask.key.fingerprint, %target, "SSH agent: signed under a grant");
                return true;
            }
        }
        // A lock between the question and the answer voids the answer.
        let locks = *app.state::<VaultState>().locks().borrow();
        let (reply, answer) = oneshot::channel();
        let id = self.next();
        {
            let mut pending = self.pending.lock();
            let mine = requester(&ask.client);
            let own = pending
                .iter()
                .filter(|p| matches!(&p.waiting, Waiting::Sign(a) if mine.is_some() && requester(&a.client) == mine))
                .count();
            if pending.len() >= MAX_PENDING || own >= MAX_PENDING_EACH {
                return false;
            }
            pending.push_back(Pending {
                id,
                waiting: Waiting::Sign(ask.clone()),
                reply: Some(reply),
            });
        }
        changed(app, true);
        let answer = tokio::time::timeout(ASK_FOR, answer).await;
        self.pending.lock().retain(|p| p.id != id);
        changed(app, false);
        let mut answer = match answer {
            Ok(Ok(answer)) => answer,
            _ => Answer::Deny,
        };
        if *app.state::<VaultState>().locks().borrow() != locks || !self.vault_open(app) {
            answer = Answer::Deny;
        }
        tracing::info!(key = %ask.key.fingerprint, ?answer, "SSH agent: asked");
        match answer {
            Answer::Deny => false,
            Answer::Once => true,
            Answer::Grant => {
                if let Some((target, anchor)) = grant {
                    let mut grants = self.grants.lock();
                    // Checked again under the grants' lock: a lock that came
                    // after the check above has cleared them, and its counter
                    // moved before.
                    if *app.state::<VaultState>().locks().borrow() == locks {
                        grants.push(Grant {
                            id: self.next(),
                            fingerprint: ask.key.fingerprint.clone(),
                            key_name: ask.key.name.clone(),
                            target,
                            target_label: target_label(app, &ask.target),
                            anchor,
                            app: client_label(&ask.client),
                            until: Instant::now() + GRANT_FOR,
                        });
                    }
                }
                true
            }
        }
    }

    /// Locking: every grant goes, every open question is declined. Requests
    /// waiting for an unlock keep waiting.
    fn on_lock(&self) {
        self.grants.lock().clear();
        let mut pending = self.pending.lock();
        for waiting in pending.iter_mut() {
            if let Some(reply) = waiting.reply.take() {
                let _ = reply.send(Answer::Deny);
            }
        }
        pending.retain(|p| matches!(p.waiting, Waiting::Unlock(_)));
    }
}

/// Tells the page the questions changed; `show` brings the window up.
fn changed(app: &AppHandle, show: bool) {
    if show {
        #[cfg(desktop)]
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
        }
    }
    let _ = app.emit("ssh-agent-request", ());
}

/// `text` from another program, safe to log and show.
fn shown(text: &str) -> String {
    crate::passkeys::shown(text)
}

fn client_label(client: &Client) -> String {
    client
        .app
        .map(str::to_string)
        .or_else(|| client.chain.get(1).map(|p| p.name.clone()))
        .or_else(|| client.chain.first().map(|p| p.name.clone()))
        .unwrap_or_default()
}

fn server_label(server: &Server) -> String {
    let address = if server.port == 22 {
        server.address.clone()
    } else {
        format!("{}:{}", server.address, server.port)
    };
    match &server.name {
        Some(name) if *name != server.address => format!("{name} ({address})"),
        _ => address,
    }
}

fn target_label(app: &AppHandle, target: &Target) -> String {
    match target {
        Target::Login {
            user,
            host_fingerprint,
            verified,
        } => {
            let server = host_fingerprint
                .as_deref()
                .filter(|_| *verified)
                .and_then(|fp| keys::server_for(&app.state::<VaultState>(), fp))
                .map(|s| server_label(&s))
                .or_else(|| host_fingerprint.clone())
                .unwrap_or_else(|| "?".into());
            format!("{user}@{server}")
        }
        Target::Signature { namespace } => format!("SSHSIG {namespace}"),
        Target::Other => "?".into(),
    }
}

// ── Starting ───────────────────────────────────────────────

/// Starts what the settings switched on, and the watch that drops grants
/// on every lock.
pub(crate) fn start(app: &AppHandle) {
    let mut locks = app.state::<VaultState>().locks();
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        while locks.changed().await.is_ok() {
            handle.state::<Agent>().on_lock();
            changed(&handle, false);
        }
    });
    let settings = app.state::<Agent>().settings();
    if settings.enabled {
        run(app, true);
        if settings.environment {
            if let Some(address) = server::address(app) {
                if let Err(error) = setup::refresh_environment(&address) {
                    tracing::warn!(%error, "SSH agent: SSH_AUTH_SOCK wasn't set");
                }
            }
        }
    }
}

/// Starts or stops the socket.
fn run(app: &AppHandle, on: bool) {
    let agent = app.state::<Agent>();
    let mut running = agent.running.lock();
    *running = None;
    *agent.problem.lock() = None;
    if !on {
        return;
    }
    match server::start(app) {
        Ok(started) => {
            tracing::info!(path = %started.path, "SSH agent: listening");
            *running = Some(started);
        }
        Err(error) => {
            tracing::warn!(%error, "SSH agent didn't start");
            *agent.problem.lock() = Some(error);
        }
    }
}

// ── The dialog ─────────────────────────────────────────────

/// A question, as the dialog shows it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestView {
    id: u64,
    /// `sign`, or `unlock` (something asked while the vault was locked).
    kind: &'static str,
    locked: bool,
    /// The known app in the chain ("Claude Code"), else the asking process.
    client: String,
    /// The process chain, the asking one first.
    chain: Vec<String>,
    key_name: String,
    fingerprint: String,
    source: Option<Source>,
    /// The master password is asked again.
    verify: bool,
    /// `login`, `signature` or `other`.
    target: &'static str,
    user: Option<String>,
    server: Option<Server>,
    host_fingerprint: Option<String>,
    /// The host key came from a checked `session-bind`.
    host_verified: bool,
    namespace: Option<String>,
    forwarded: bool,
    /// "For 15 minutes" is offered.
    can_grant: bool,
    /// More questions after this one.
    waiting: usize,
}

#[tauri::command]
pub(crate) fn ssh_agent_request(app: AppHandle, agent: State<'_, Agent>) -> Option<RequestView> {
    let pending = agent.pending.lock();
    let first = pending.front()?;
    let locked = !agent.vault_open(&app);
    let waiting = pending.len() - 1;
    let chain = |client: &Client| client.chain.iter().map(|p| p.name.clone()).collect();
    Some(match &first.waiting {
        Waiting::Unlock(client) => RequestView {
            id: first.id,
            kind: "unlock",
            locked,
            client: client_label(client),
            chain: chain(client),
            key_name: String::new(),
            fingerprint: String::new(),
            source: None,
            verify: false,
            target: "other",
            user: None,
            server: None,
            host_fingerprint: None,
            host_verified: false,
            namespace: None,
            forwarded: false,
            can_grant: false,
            waiting,
        },
        Waiting::Sign(ask) => {
            let (target, user, host_fingerprint, host_verified, namespace) = match &ask.target {
                Target::Login {
                    user,
                    host_fingerprint,
                    verified,
                } => (
                    "login",
                    Some(user.clone()),
                    host_fingerprint.clone(),
                    *verified,
                    None,
                ),
                Target::Signature { namespace } => {
                    ("signature", None, None, false, Some(namespace.clone()))
                }
                Target::Other => ("other", None, None, false, None),
            };
            // Only a host key the server proved names a server.
            let server = host_fingerprint
                .as_deref()
                .filter(|_| host_verified)
                .and_then(|fp| keys::server_for(&app.state::<VaultState>(), fp));
            RequestView {
                id: first.id,
                kind: "sign",
                locked,
                client: client_label(&ask.client),
                chain: chain(&ask.client),
                key_name: shown(&ask.key.name),
                fingerprint: ask.key.fingerprint.clone(),
                source: Some(ask.key.source),
                verify: ask.key.reprompt,
                target,
                user: user.map(|u| shown(&u)),
                server,
                host_fingerprint,
                host_verified,
                namespace: namespace.map(|n| shown(&n)),
                forwarded: ask.forwarded,
                can_grant: ask.grant().is_some(),
                waiting,
            }
        }
    })
}

/// The person's answer to question `id`.
#[tauri::command]
pub(crate) async fn ssh_agent_answer(
    app: AppHandle,
    vault: State<'_, VaultState>,
    id: u64,
    answer: Answer,
    password: Option<String>,
) -> Result<()> {
    let agent = app.state::<Agent>();
    let (verify, unlock) = {
        let pending = agent.pending.lock();
        match pending.iter().find(|p| p.id == id) {
            Some(Pending {
                waiting: Waiting::Sign(ask),
                ..
            }) => (ask.key.reprompt, false),
            Some(_) => (false, true),
            None => return Err(Failure::new("not-found", "This request is over.")),
        }
    };
    if unlock {
        // Only "no" is answered here; a yes is unlocking the vault.
        if answer == Answer::Deny {
            agent.pending.lock().retain(|p| p.id != id);
            changed(&app, false);
        }
        return Ok(());
    }
    if answer != Answer::Deny {
        if !agent.vault_open(&app) {
            return Err(Failure::locked());
        }
        if verify {
            let password = Zeroizing::new(password.unwrap_or_default());
            crate::passkeys::check_master_password(&vault, password).await?;
        }
        // Clicking yes is something the person did.
        vault.touch();
    }
    let reply = {
        let mut pending = agent.pending.lock();
        let reply = pending
            .iter_mut()
            .find(|p| p.id == id)
            .and_then(|p| p.reply.take());
        pending.retain(|p| p.id != id);
        reply
    };
    if let Some(reply) = reply {
        let answer = if verify && answer == Answer::Grant {
            Answer::Once
        } else {
            answer
        };
        let _ = reply.send(answer);
    }
    changed(&app, false);
    Ok(())
}

// ── The settings ───────────────────────────────────────────

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyView {
    name: String,
    fingerprint: String,
    source: Source,
    offered: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GrantView {
    id: u64,
    key_name: String,
    target: String,
    client: String,
    minutes_left: u64,
}

/// What the settings show.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentStatus {
    settings: Settings,
    /// `unix`, `windows` or `none`.
    platform: &'static str,
    active: bool,
    /// The socket's path or the pipe's name.
    address: Option<String>,
    problem: Option<String>,
    /// The keys of the open vault; empty while locked.
    keys: Vec<KeyView>,
    locked: bool,
    grants: Vec<GrantView>,
    /// The line that points a shell at the agent.
    shell: Option<String>,
    /// Where [`setup`] sets `SSH_AUTH_SOCK` for every program, if it can.
    environment_target: Option<String>,
    config: Option<setup::ConfigState>,
}

fn status_of(app: &AppHandle) -> AgentStatus {
    let agent = app.state::<Agent>();
    let settings = agent.settings();
    let vault = app.state::<VaultState>();
    let locked = !agent.vault_open(app);
    let keys = keys::all(&vault)
        .into_iter()
        .map(|key| KeyView {
            offered: !settings.hidden.contains(&key.fingerprint),
            name: key.name,
            fingerprint: key.fingerprint,
            source: key.source,
        })
        .collect();
    let now = Instant::now();
    let grants = {
        let mut grants = agent.grants.lock();
        grants.retain(|g| g.until > now);
        grants
            .iter()
            .map(|g| GrantView {
                id: g.id,
                key_name: shown(&g.key_name),
                target: shown(&g.target_label),
                client: g.app.clone(),
                minutes_left: (g.until - now).as_secs().div_ceil(60),
            })
            .collect()
    };
    let address = server::address(app);
    let platform = if cfg!(windows) {
        "windows"
    } else if cfg!(any(target_os = "linux", target_os = "macos")) {
        "unix"
    } else {
        "none"
    };
    let active = agent.running.lock().is_some();
    let problem = agent.problem.lock().clone();
    AgentStatus {
        active,
        problem,
        shell: address.as_deref().map(setup::shell_line),
        environment_target: setup::environment_target(),
        config: address
            .as_deref()
            .and_then(|address| setup::config_state(&vault, address)),
        address,
        platform,
        keys,
        locked,
        grants,
        settings,
    }
}

#[tauri::command]
pub(crate) async fn ssh_agent_status(app: AppHandle) -> AgentStatus {
    // UwUSSH's keys show in the list too.
    crate::suite::load_ssh_space(&app, &app.state::<VaultState>()).await;
    status_of(&app)
}

#[tauri::command]
pub(crate) fn set_ssh_agent(app: AppHandle, settings: Settings) -> Result<AgentStatus> {
    let agent = app.state::<Agent>();
    let before = agent.settings();
    let mut settings = settings;
    settings.hidden.sort();
    settings.hidden.dedup();
    agent.save(&settings)?;
    if settings.enabled != before.enabled || (settings.enabled && agent.running.lock().is_none()) {
        run(&app, settings.enabled);
    }
    let environment = settings.enabled && settings.environment;
    if environment != (before.enabled && before.environment) {
        let address = server::address(&app).unwrap_or_default();
        setup::set_environment(environment, &address).map_err(|e| Failure::new("io", e))?;
    }
    if !settings.forwarding {
        // Questions from a forwarded agent were allowed when they came.
        let mut pending = agent.pending.lock();
        for waiting in pending.iter_mut() {
            if matches!(&waiting.waiting, Waiting::Sign(ask) if ask.forwarded) {
                if let Some(reply) = waiting.reply.take() {
                    let _ = reply.send(Answer::Deny);
                }
            }
        }
    }
    Ok(status_of(&app))
}

#[tauri::command]
pub(crate) fn ssh_agent_revoke(app: AppHandle, id: Option<u64>) -> AgentStatus {
    let agent = app.state::<Agent>();
    match id {
        Some(id) => agent.grants.lock().retain(|g| g.id != id),
        None => agent.grants.lock().clear(),
    }
    status_of(&app)
}

/// Writes `~/.ssh/uwulock/config` from UwUSSH's hosts; with `include`, also
/// puts the `Include` line at the end of `~/.ssh/config`.
#[tauri::command]
pub(crate) async fn ssh_agent_write_config(app: AppHandle, include: bool) -> Result<AgentStatus> {
    let vault = app.state::<VaultState>();
    crate::suite::load_ssh_space(&app, &vault).await;
    let address = server::address(&app).ok_or_else(|| Failure::new("unsupported", "not here"))?;
    let hosts = keys::config_hosts(&vault).ok_or_else(|| {
        Failure::new(
            "feature-off",
            "UwUSSH's hosts aren't there: they need UwULock Server's suite vault.",
        )
    })?;
    setup::write_config(&hosts, &address, include).map_err(|e| Failure::new("io", e))?;
    Ok(status_of(&app))
}
