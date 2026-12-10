//! The JSON-RPC side of the MCP server: `initialize`, `ping`, `tools/list`,
//! `tools/call`, and the questions to the person a tool waits for.
//!
//! One question per call, nothing remembered: no "for a while", no grant.
//! A question waits [`ASK_FOR`] at most (below the usual client timeout of a
//! minute); no answer, a lock or switching off is a no.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::oneshot;
use uwulock_bitwarden::vault::{Folder, Item, ItemKind};
use uwulock_core::generator;
use zeroize::Zeroizing;

use super::Reply;
use crate::App;

/// How long a question waits for the person.
const ASK_FOR: Duration = Duration::from_secs(55);
/// Questions waiting at once; more are turned down straight away. Below
/// [`super::AT_ONCE`], so a waiting question never blocks `vault_status`.
pub(crate) const MAX_PENDING: usize = 4;
/// Sessions remembered (for the client's name); the oldest goes first.
const MAX_SESSIONS: usize = 16;
/// The protocol versions spoken, the newest first.
const VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
/// Search results at most, and without a `limit`.
const MAX_HITS: usize = 50;
const DEFAULT_HITS: usize = 20;

/// What `vault_status` answers. The counts are `None` while locked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub locked: bool,
    pub entries: Option<u32>,
    pub weak: Option<u32>,
    pub reused: Option<u32>,
}

impl Status {
    const LOCKED: Status = Status {
        locked: true,
        entries: None,
        weak: None,
        reused: None,
    };
}

// ── The questions ──────────────────────────────────────────

/// What a question shows: who asks, for what, about which item. The
/// client's name is what it said about itself in `initialize`.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Ask {
    client: String,
    tool: &'static str,
    item: Option<String>,
    /// For `create_login`: what will be written (never the password).
    username: Option<String>,
    /// For `create_login` the new address; otherwise the item's first host and its
    /// folder, so two items of the same name can be told apart.
    uri: Option<String>,
    folder: Option<String>,
    /// A password will be written (`create_login`, `update_password`).
    password: bool,
}

struct Pending {
    id: u64,
    ask: Ask,
    reply: Option<oneshot::Sender<bool>>,
}

#[derive(Default)]
pub(crate) struct Asks {
    pending: Mutex<VecDeque<Pending>>,
    next_id: AtomicU64,
    /// `Mcp-Session-Id` → the client's name, from `initialize`.
    sessions: Mutex<VecDeque<(String, String)>>,
}

#[cfg(test)]
impl Asks {
    pub(crate) fn has_client(&self, name: &str) -> bool {
        self.sessions.lock().iter().any(|(_, n)| n == name)
    }
}

/// A question, as the dialog shows it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestView {
    id: u64,
    /// The client's own name for itself (`clientInfo.name`): unchecked.
    client: String,
    /// `get_username`, `get_password`, `get_totp`, `create_login`, `update_password`.
    tool: &'static str,
    /// The item's name; for `create_login` the new one's.
    item: Option<String>,
    username: Option<String>,
    /// `create_login`: the new address; otherwise the item's first host.
    uri: Option<String>,
    /// `create_login`: the new folder; otherwise the item's.
    folder: Option<String>,
    /// A password will be written.
    password: bool,
    /// More questions after this one.
    waiting: usize,
}

/// The person's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Answer {
    Deny,
    Allow,
}

/// Tells the page the questions changed; `show` brings the window up.
fn changed(app: &App, show: bool) {
    if show {
        app.host().show_window();
    }
    app.emit("mcp-request", ());
}

/// Every open question is a no: the vault locked or the server went off.
pub(crate) fn on_lock(app: &App) {
    let had = {
        let mut pending = app.mcp().asks.pending.lock();
        for waiting in pending.iter_mut() {
            if let Some(reply) = waiting.reply.take() {
                let _ = reply.send(false);
            }
        }
        let had = !pending.is_empty();
        pending.clear();
        had
    };
    if had {
        changed(app, false);
    }
}

/// Whether the person says yes to `ask` within `wait`. A lock between the
/// question and the answer voids a yes.
async fn approve(app: &App, ask: Ask, wait: Duration) -> bool {
    let asks = &app.mcp().asks;
    let locks = *app.vault().locks().borrow();
    let (reply, answer) = oneshot::channel();
    let id = asks.next_id.fetch_add(1, Ordering::Relaxed) + 1;
    {
        let mut pending = asks.pending.lock();
        if pending.len() >= MAX_PENDING {
            return false;
        }
        pending.push_back(Pending {
            id,
            ask: ask.clone(),
            reply: Some(reply),
        });
    }
    // Goes with the call too: a caller that went away takes its question along.
    let asking = Asking { app, id };
    changed(app, true);
    let answer = tokio::time::timeout(wait, answer).await;
    drop(asking);
    let yes = matches!(answer, Ok(Ok(true))) && *app.vault().locks().borrow() == locks;
    tracing::info!(tool = ask.tool, yes, "MCP: asked");
    yes
}

/// Takes question `id` off the list when the call ends, however it ends.
struct Asking<'a> {
    app: &'a App,
    id: u64,
}

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        self.app
            .mcp()
            .asks
            .pending
            .lock()
            .retain(|p| p.id != self.id);
        changed(self.app, false);
    }
}

impl App {
    /// The first question waiting, as the dialog shows it.
    pub fn mcp_request(&self) -> Option<RequestView> {
        let pending = self.mcp().asks.pending.lock();
        let first = pending.front()?;
        let ask = first.ask.clone();
        Some(RequestView {
            id: first.id,
            client: ask.client,
            tool: ask.tool,
            item: ask.item,
            username: ask.username,
            uri: ask.uri,
            folder: ask.folder,
            password: ask.password,
            waiting: pending.len() - 1,
        })
    }

    /// The person's answer to question `id`.
    pub fn mcp_answer(&self, id: u64, answer: Answer) -> crate::Result<()> {
        let reply = {
            let mut pending = self.mcp().asks.pending.lock();
            let reply = pending
                .iter_mut()
                .find(|p| p.id == id)
                .and_then(|p| p.reply.take());
            pending.retain(|p| p.id != id);
            reply
        };
        let Some(reply) = reply else {
            return Err(crate::Failure::new("not-found", "This request is over."));
        };
        if answer == Answer::Allow {
            // Clicking yes is something the person did.
            self.vault().touch();
        }
        let _ = reply.send(answer == Answer::Allow);
        changed(self, false);
        Ok(())
    }
}

// ── JSON-RPC ───────────────────────────────────────────────

/// Answers one JSON-RPC message (a request, a notification or a response).
pub(crate) async fn handle(app: &App, session: Option<&str>, body: &[u8]) -> Reply {
    let Ok(message) = serde_json::from_slice::<Value>(body) else {
        return Reply::json(400, error(Value::Null, -32700, "Parse error"), None);
    };
    let Some(object) = message.as_object() else {
        // Batches went in 2025-06-18.
        return Reply::json(
            400,
            error(Value::Null, -32600, "Send one message per request."),
            None,
        );
    };
    let Some(method) = object.get("method").and_then(Value::as_str) else {
        // A response to something the server never asks: taken and dropped.
        return Reply::status(202, "Accepted");
    };
    let Some(id) = object.get("id").cloned() else {
        // A notification (`notifications/initialized`, `notifications/cancelled`).
        return Reply::status(202, "Accepted");
    };
    if !(id.is_string() || id.is_number()) {
        return Reply::json(400, error(Value::Null, -32600, "Invalid id."), None);
    }
    let params = object.get("params").cloned().unwrap_or(Value::Null);
    let client = session
        .and_then(|session| {
            let sessions = app.mcp().asks.sessions.lock();
            sessions
                .iter()
                .find(|(s, _)| s == session)
                .map(|(_, name)| name.clone())
        })
        .unwrap_or_default();
    let (body, session) = match method {
        "initialize" => {
            let (result, session) = initialize(app, &params);
            (result_of(id, result), Some(session))
        }
        "ping" => (result_of(id, json!({})), None),
        "tools/list" => (result_of(id, json!({ "tools": tools() })), None),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            if !TOOLS.contains(&name) {
                (error(id, -32602, &format!("Unknown tool: {name}")), None)
            } else {
                let arguments = params.get("arguments").cloned().unwrap_or(json!({}));
                let result = match call(app, &client, name, &arguments).await {
                    Ok(text) => json!({ "content": [{ "type": "text", "text": text.as_str() }] }),
                    Err(message) => json!({
                        "content": [{ "type": "text", "text": message }],
                        "isError": true,
                    }),
                };
                (result_of(id, result), None)
            }
        }
        _ => (error(id, -32601, "Method not found"), None),
    };
    Reply::json(200, body, session)
}

fn result_of(id: Value, result: Value) -> Zeroizing<String> {
    let message = json!({ "jsonrpc": "2.0", "id": id, "result": result });
    Zeroizing::new(serde_json::to_string(&message).expect("JSON serialises"))
}

fn error(id: Value, code: i32, message: &str) -> Zeroizing<String> {
    let message = json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message },
    });
    Zeroizing::new(serde_json::to_string(&message).expect("JSON serialises"))
}

/// The handshake: the version both speak, and a session that names the
/// client in later questions.
fn initialize(app: &App, params: &Value) -> (Value, String) {
    let asked = params.get("protocolVersion").and_then(Value::as_str);
    let version = VERSIONS
        .iter()
        .find(|v| Some(**v) == asked)
        .unwrap_or(&VERSIONS[0]);
    let name = params
        .pointer("/clientInfo/name")
        .and_then(Value::as_str)
        .map(|name| name.chars().take(64).collect::<String>())
        .map(|name| crate::passkeys::shown(&name))
        .unwrap_or_default();
    let session = uuid::Uuid::new_v4().to_string();
    {
        let mut sessions = app.mcp().asks.sessions.lock();
        if sessions.len() >= MAX_SESSIONS {
            sessions.pop_front();
        }
        sessions.push_back((session.clone(), name));
    }
    let result = json!({
        "protocolVersion": version,
        "capabilities": { "tools": { "listChanged": false } },
        "serverInfo": { "name": "uwulock", "title": "UwULock", "version": env!("CARGO_PKG_VERSION") },
        "instructions": "UwULock is the person's password manager. search_items finds logins by \
            name, folder or website; usernames, passwords and codes come one at a time, and only \
            after the person allows each in UwULock. Ask for a secret only when it is needed.",
    });
    (result, session)
}

// ── The tools ──────────────────────────────────────────────

const TOOLS: [&str; 8] = [
    "vault_status",
    "search_items",
    "get_username",
    "get_password",
    "get_totp",
    "generate_password",
    "create_login",
    "update_password",
];

fn tools() -> Value {
    let by_id = json!({
        "type": "object",
        "properties": { "id": { "type": "string", "description": "The item's id from search_items." } },
        "required": ["id"],
    });
    let read_only = json!({ "readOnlyHint": true, "openWorldHint": false });
    json!([
        {
            "name": "vault_status",
            "description": "Whether the vault is locked, how many items it has, and how many logins have a weak or a reused password. Counts only.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": read_only,
        },
        {
            "name": "search_items",
            "description": "Finds items of the personal vault by name, folder or website. Returns id, name, type, folder, domains and weak/reused flags; never usernames, passwords, notes or codes. Needs the vault unlocked. An empty query lists items.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_HITS },
                },
                "required": ["query"],
            },
            "annotations": read_only,
        },
        {
            "name": "get_username",
            "description": "The username of a login. The person must allow it in UwULock first.",
            "inputSchema": by_id,
            "annotations": read_only,
        },
        {
            "name": "get_password",
            "description": "The password of a login. The person must allow it in UwULock first.",
            "inputSchema": by_id,
            "annotations": read_only,
        },
        {
            "name": "get_totp",
            "description": "The current one-time code of a login and the seconds it stays valid. The person must allow it in UwULock first.",
            "inputSchema": by_id,
            "annotations": read_only,
        },
        {
            "name": "generate_password",
            "description": "A new random password (length 5-128, character sets) or passphrase (passphrase: true, 3-20 words). Touches no vault data.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "passphrase": { "type": "boolean" },
                    "length": { "type": "integer", "minimum": generator::MIN_LENGTH, "maximum": generator::MAX_LENGTH },
                    "lowercase": { "type": "boolean" },
                    "uppercase": { "type": "boolean" },
                    "digits": { "type": "boolean" },
                    "symbols": { "type": "boolean" },
                    "avoidAmbiguous": { "type": "boolean" },
                    "words": { "type": "integer", "minimum": generator::MIN_WORDS, "maximum": generator::MAX_WORDS },
                    "separator": { "type": "string" },
                    "capitalize": { "type": "boolean" },
                    "includeNumber": { "type": "boolean" },
                },
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        },
        {
            "name": "create_login",
            "description": "Saves a new login in the personal vault. The person must allow it in UwULock first. Returns the new item's id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "username": { "type": "string" },
                    "password": { "type": "string" },
                    "uri": { "type": "string" },
                    "folder": { "type": "string", "description": "An existing folder's name." },
                },
                "required": ["name"],
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false },
        },
        {
            "name": "update_password",
            "description": "Replaces the password of a login (the old one goes to its history). The person must allow it in UwULock first.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "password": { "type": "string" },
                },
                "required": ["id", "password"],
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "openWorldHint": false },
        },
    ])
}

type ToolResult = std::result::Result<Zeroizing<String>, String>;

fn locked() -> String {
    "The vault is locked: unlock UwULock first.".into()
}

fn not_found() -> String {
    // The same for an item that is there but out of reach.
    "No such item.".into()
}

fn denied() -> String {
    "The person didn't allow it in UwULock.".into()
}

fn args<T: serde::de::DeserializeOwned>(arguments: &Value) -> std::result::Result<T, String> {
    serde_json::from_value(arguments.clone()).map_err(|e| format!("Invalid arguments: {e}"))
}

fn text(value: impl Into<String>) -> ToolResult {
    Ok(Zeroizing::new(value.into()))
}

#[derive(Deserialize)]
struct ById {
    id: String,
}

#[derive(Deserialize)]
struct Search {
    #[serde(default)]
    query: String,
    #[serde(default)]
    limit: Option<usize>,
}

async fn call(app: &App, client: &str, name: &str, arguments: &Value) -> ToolResult {
    match name {
        "vault_status" => text(serde_json::to_string(&status(app)).expect("serialises")),
        "search_items" => {
            let search: Search = args(arguments)?;
            let limit = search.limit.unwrap_or(DEFAULT_HITS).clamp(1, MAX_HITS);
            let hits = with_open(app, |items, folders, hidden| {
                Ok(search_in(items, folders, hidden, &search.query, limit))
            })?;
            text(serde_json::to_string(&hits).expect("serialises"))
        }
        "get_username" | "get_password" | "get_totp" => {
            let ById { id } = args(arguments)?;
            let tool = TOOLS.iter().find(|t| **t == name).copied().unwrap_or("");
            // What is asked must be there before anyone is asked.
            let (item, uri, folder) = with_item(app, &id, |item, folders| {
                secret(item, tool)?;
                Ok(described(item, folders))
            })?;
            let ask = Ask {
                client: client.to_string(),
                tool,
                item: Some(item),
                uri,
                folder,
                ..Ask::default()
            };
            if !approve(app, ask, ASK_FOR).await {
                return Err(denied());
            }
            with_item(app, &id, |item, _| secret(item, tool))
        }
        "generate_password" => generate(args(arguments)?),
        "create_login" => create(app, client, args(arguments)?).await,
        "update_password" => {
            let update: Update = args(arguments)?;
            let password = Zeroizing::new(update.password);
            if password.is_empty() {
                return Err("The new password is empty.".into());
            }
            let (item, uri, folder) = with_item(app, &update.id, |item, folders| {
                if item.kind != ItemKind::Login || item.login.is_none() {
                    return Err("This item isn't a login.".to_string());
                }
                Ok(described(item, folders))
            })?;
            let ask = Ask {
                client: client.to_string(),
                tool: "update_password",
                item: Some(item),
                uri,
                folder,
                password: true,
                ..Ask::default()
            };
            if !approve(app, ask, ASK_FOR).await {
                return Err(denied());
            }
            // Checked again: the item may have left the reach while the person was asked.
            with_item(app, &update.id, |_, _| Ok(()))?;
            app.health_save_password(update.id, password.to_string())
                .await
                .map_err(|e| e.message().to_string())?;
            text("Saved.")
        }
        _ => Err(not_found()),
    }
}

/// The counts of the account on screen; `vault_status` needs no question.
fn status(app: &App) -> Status {
    let state = app.vault();
    let Ok((id, _)) = state.active_account() else {
        return Status::LOCKED;
    };
    let unlocked = state.unlocked.read();
    let Some(open) = unlocked.get(&id) else {
        return Status::LOCKED;
    };
    count(&open.vault.items)
}

/// The counts of an open vault: entries outside the trash, and the logins
/// the password check finds weak or sharing their password with another.
fn count(items: &[Item]) -> Status {
    let entries = items.iter().filter(|item| !item.deleted).count();
    let report = uwulock_core::health::prepare(items).report;
    let weak = report.findings.iter().filter(|f| f.weak).count();
    let reused = report.findings.iter().filter(|f| f.reused > 0).count();
    Status {
        locked: false,
        entries: Some(entries as u32),
        weak: Some(weak as u32),
        reused: Some(reused as u32),
    }
}

/// Runs `f` on the open vault of the account on screen, without counting as
/// activity. `hidden` says which items are canaries.
fn with_open<T>(
    app: &App,
    f: impl FnOnce(&[Item], &[Folder], &dyn Fn(&Item) -> bool) -> std::result::Result<T, String>,
) -> std::result::Result<T, String> {
    let state = app.vault();
    let (id, _) = state.active_account().map_err(|_| locked())?;
    let unlocked = state.unlocked.read();
    let open = unlocked.get(&id).ok_or_else(locked)?;
    let hidden = |item: &Item| crate::extras::is_canary(item, &open.canaries);
    f(&open.vault.items, &open.vault.folders, &hidden)
}

/// Runs `f` on one item in reach (and the folders).
fn with_item<T>(
    app: &App,
    id: &str,
    f: impl FnOnce(&Item, &[Folder]) -> std::result::Result<T, String>,
) -> std::result::Result<T, String> {
    with_open(app, |items, folders, hidden| {
        let item = items
            .iter()
            .find(|item| item.id == id && in_reach(item) && !hidden(item))
            .ok_or_else(not_found)?;
        f(item, folders)
    })
}

fn folder_name(item: &Item, folders: &[Folder]) -> Option<String> {
    let id = item.folder_id.as_deref()?;
    folders.iter().find(|f| f.id == id).map(|f| f.name.clone())
}

/// The hosts of a login's addresses, each once, in their order.
fn hosts(item: &Item) -> Vec<String> {
    let mut hosts: Vec<String> = Vec::new();
    for uri in item.login.iter().flat_map(|login| login.uris.iter()) {
        if let Some(host) = crate::vault::host_of(&uri.uri) {
            if !hosts.contains(&host) {
                hosts.push(host);
            }
        }
    }
    hosts
}

/// What a question shows of an item: its name, first host and folder (nothing secret).
fn described(item: &Item, folders: &[Folder]) -> (String, Option<String>, Option<String>) {
    let shown = |text: &str| crate::passkeys::shown(text);
    (
        shown(&item.name),
        hosts(item).first().map(|h| shown(h)),
        folder_name(item, folders).map(|f| shown(&f)),
    )
}

/// The personal vault only: no organisation's item, none behind the master
/// password re-prompt, none in the trash, none that didn't decrypt.
fn in_reach(item: &Item) -> bool {
    item.organization_id.is_none() && !item.reprompt && !item.deleted && !item.broken
}

/// One search result. Nothing secret.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Hit {
    id: String,
    name: String,
    #[serde(rename = "type")]
    kind: crate::vault::ShownKind,
    folder: Option<String>,
    domains: Vec<String>,
    weak: bool,
    reused: bool,
}

fn search_in(
    items: &[Item],
    folders: &[Folder],
    hidden: &dyn Fn(&Item) -> bool,
    query: &str,
    limit: usize,
) -> Vec<Hit> {
    let query = query.trim().to_lowercase();
    let findings = uwulock_core::health::prepare(items).report.findings;
    items
        .iter()
        .filter(|item| in_reach(item) && !hidden(item))
        .filter_map(|item| {
            let folder = folder_name(item, folders);
            let domains = hosts(item);
            let name = item.name.to_string();
            let matches = query.is_empty()
                || name.to_lowercase().contains(&query)
                || folder
                    .as_deref()
                    .is_some_and(|f| f.to_lowercase().contains(&query))
                || domains.iter().any(|d| d.to_lowercase().contains(&query));
            if !matches {
                return None;
            }
            let finding = findings.iter().find(|f| f.id == item.id);
            Some(Hit {
                id: item.id.clone(),
                kind: crate::vault::ShownKind::of(item),
                name,
                folder,
                domains,
                weak: finding.is_some_and(|f| f.weak),
                reused: finding.is_some_and(|f| f.reused > 0),
            })
        })
        .take(limit)
        .collect()
}

/// The secret `tool` reads; an error when the item has none.
fn secret(item: &Item, tool: &str) -> ToolResult {
    let login = item
        .login
        .as_ref()
        .filter(|_| item.kind == ItemKind::Login)
        .ok_or("This item isn't a login.")?;
    let present = |value: &Option<Zeroizing<String>>| {
        value
            .as_ref()
            .filter(|v| !v.is_empty())
            .map(|v| Zeroizing::new(v.to_string()))
    };
    match tool {
        "get_username" => {
            present(&login.username).ok_or_else(|| "This login has no username.".into())
        }
        "get_password" => {
            present(&login.password).ok_or_else(|| "This login has no password.".into())
        }
        _ => {
            let key = present(&login.totp).ok_or("This login has no authenticator key.")?;
            let totp = uwulock_core::totp::Totp::parse(&key)
                .map_err(|_| "This login's authenticator key isn't readable.".to_string())?;
            let codes = totp.codes_at(crate::vault::now());
            let answer = json!({ "code": codes.code.as_str(), "secondsLeft": codes.remaining });
            text(serde_json::to_string(&answer).expect("serialises"))
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Generate {
    passphrase: bool,
    length: Option<usize>,
    lowercase: Option<bool>,
    uppercase: Option<bool>,
    digits: Option<bool>,
    symbols: Option<bool>,
    avoid_ambiguous: Option<bool>,
    words: Option<usize>,
    separator: Option<String>,
    capitalize: Option<bool>,
    include_number: Option<bool>,
}

fn generate(asked: Generate) -> ToolResult {
    if asked.passphrase {
        let base = generator::PassphraseOptions::default();
        let options = generator::PassphraseOptions {
            words: asked.words.unwrap_or(base.words),
            separator: asked.separator.unwrap_or(base.separator),
            capitalize: asked.capitalize.unwrap_or(base.capitalize),
            include_number: asked.include_number.unwrap_or(base.include_number),
        };
        return Ok(generator::passphrase(&options));
    }
    let base = generator::Options::default();
    let options = generator::Options {
        length: asked.length.unwrap_or(base.length),
        lowercase: asked.lowercase.unwrap_or(base.lowercase),
        uppercase: asked.uppercase.unwrap_or(base.uppercase),
        digits: asked.digits.unwrap_or(base.digits),
        symbols: asked.symbols.unwrap_or(base.symbols),
        avoid_ambiguous: asked.avoid_ambiguous.unwrap_or(base.avoid_ambiguous),
        ..base
    };
    if !(generator::MIN_LENGTH..=generator::MAX_LENGTH).contains(&options.length) {
        return Err(format!(
            "The length must be {} to {}.",
            generator::MIN_LENGTH,
            generator::MAX_LENGTH
        ));
    }
    options.check().map_err(|e| e.to_string())?;
    Ok(generator::password(&options))
}

#[derive(Deserialize)]
struct Create {
    name: String,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    uri: Option<String>,
    #[serde(default)]
    folder: Option<String>,
}

#[derive(Deserialize)]
struct Update {
    id: String,
    password: String,
}

async fn create(app: &App, client: &str, create: Create) -> ToolResult {
    let password = create.password.map(Zeroizing::new);
    let name = create.name.trim().to_string();
    if name.is_empty() {
        return Err("The name is empty.".into());
    }
    let folder = match create
        .folder
        .as_deref()
        .map(str::trim)
        .filter(|f| !f.is_empty())
    {
        Some(wanted) => Some(with_open(app, |_, folders, _| {
            folders
                .iter()
                .find(|f| f.name.eq_ignore_ascii_case(wanted))
                .map(|f| (f.id.clone(), f.name.clone()))
                .ok_or_else(|| format!("No folder named {wanted:?}."))
        })?),
        None => {
            with_open(app, |_, _, _| Ok(()))?;
            None
        }
    };
    let shown = |text: &Option<String>| {
        text.as_deref()
            .filter(|t| !t.is_empty())
            .map(crate::passkeys::shown)
    };
    let ask = Ask {
        client: client.to_string(),
        tool: "create_login",
        item: Some(crate::passkeys::shown(&name)),
        username: shown(&create.username),
        uri: shown(&create.uri),
        folder: folder.as_ref().map(|(_, name)| name.clone()),
        password: password.as_ref().is_some_and(|p| !p.is_empty()),
    };
    if !approve(app, ask, ASK_FOR).await {
        return Err(denied());
    }
    let draft = draft(
        &name,
        folder.map(|(id, _)| id),
        create.username,
        password.as_ref().map(|p| p.as_str()),
        create.uri,
    )?;
    let id = app
        .save_item(None, draft)
        .await
        .map_err(|e| e.message().to_string())?;
    text(serde_json::to_string(&json!({ "id": id })).expect("serialises"))
}

/// The editor's draft of a new login, as `save_item` takes it.
fn draft(
    name: &str,
    folder_id: Option<String>,
    username: Option<String>,
    password: Option<&str>,
    uri: Option<String>,
) -> std::result::Result<crate::vault::Draft, String> {
    let uris: Vec<Value> = uri
        .iter()
        .filter(|u| !u.trim().is_empty())
        .map(|uri| json!({ "uri": uri }))
        .collect();
    let draft = Zeroizing::new(
        json!({
            "kind": "login",
            "name": name,
            "folderId": folder_id,
            "login": { "username": username, "password": password, "uris": uris },
        })
        .to_string(),
    );
    serde_json::from_str(&draft).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use uwulock_bitwarden::vault::{Login, LoginUri};

    fn app() -> (App, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("uwulock-mcp-{}", uuid::Uuid::new_v4()));
        let app = App::new(
            crate::Storage::new(dir.clone()).unwrap(),
            Arc::new(crate::host::NoHost),
        );
        (app, dir)
    }

    fn login(id: &str, name: &str, password: &str) -> Item {
        let mut item = Item::new(ItemKind::Login);
        item.id = id.into();
        item.name = Zeroizing::new(name.into());
        item.login = Some(Login {
            username: Some(Zeroizing::new("nyu@example.com".into())),
            password: Some(Zeroizing::new(password.into())),
            uris: vec![LoginUri {
                uri: Zeroizing::new(format!(
                    "https://www.{}.example.com/login",
                    name.to_lowercase()
                )),
                match_kind: None,
                checksum: None,
            }],
            ..Login::default()
        });
        item
    }

    async fn call_json(app: &App, body: Value) -> Value {
        let body = body.to_string();
        match handle(app, None, body.as_bytes()).await {
            Reply::Status {
                body: Some(body), ..
            } => serde_json::from_str(&body).unwrap(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn an_open_vault_has_counts_and_nothing_else() {
        let strong = "correct-horse-battery-staple-9!Qz";
        let mut trashed = login("t", "Trash", "x");
        trashed.deleted = true;
        let items = vec![
            login("a", "Bank", strong),
            login("b", "Shop", strong),
            login("c", "Forum", "hunter2"),
            Item::new(ItemKind::Note),
            trashed,
        ];
        let status = count(&items);
        assert_eq!(
            status,
            Status {
                locked: false,
                entries: Some(4),
                weak: Some(1),
                reused: Some(2),
            }
        );
    }

    #[test]
    fn search_stays_in_the_personal_vault_and_shows_no_secret() {
        let strong = "correct-horse-battery-staple-9!Qz";
        let mut org = login("o", "Bank Org", strong);
        org.organization_id = Some("org".into());
        let mut reprompt = login("r", "Bank Reprompt", strong);
        reprompt.reprompt = true;
        let mut trashed = login("t", "Bank Trash", strong);
        trashed.deleted = true;
        let mut filed = login("f", "Forum", "hunter2");
        filed.folder_id = Some("folder".into());
        let canary = login("k", "Bank Canary", strong);
        let items = vec![
            login("a", "Bank", strong),
            org,
            reprompt,
            trashed,
            filed,
            canary,
            login("s", "Shop", strong),
        ];
        let folders = vec![Folder {
            id: "folder".into(),
            name: "Banking".into(),
        }];
        let hidden = |item: &Item| item.id == "k";
        let hits = search_in(&items, &folders, &hidden, "bank", 50);
        let ids: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
        // By name, and by folder name.
        assert_eq!(ids, ["a", "f"]);
        assert_eq!(hits[0].domains, ["bank.example.com"]);
        assert!(hits[0].reused && !hits[0].weak);
        assert_eq!(hits[1].folder.as_deref(), Some("Banking"));
        assert!(hits[1].weak);
        // By domain; an empty query lists all in reach, up to the limit.
        assert_eq!(
            search_in(&items, &folders, &hidden, "shop.example", 50).len(),
            1
        );
        assert_eq!(search_in(&items, &folders, &hidden, "", 50).len(), 3);
        assert_eq!(search_in(&items, &folders, &hidden, "", 2).len(), 2);
        let json = serde_json::to_string(&search_in(&items, &folders, &hidden, "", 50)).unwrap();
        for secret in ["nyu@", "hunter2", strong] {
            assert!(!json.contains(secret), "{json}");
        }
    }

    #[test]
    fn a_new_logins_draft_is_what_save_item_takes() {
        let made = draft(
            "Shop",
            Some("f1".into()),
            Some("nyu@example.com".into()),
            Some("pw"),
            Some("https://shop.example.com".into()),
        )
        .unwrap();
        let shown = format!("{made:?}");
        for part in [
            "kind: Login",
            r#"name: "Shop""#,
            r#"folder_id: Some("f1")"#,
            r#"username: Some("nyu@example.com")"#,
            r#"password: Some("pw")"#,
            r#"uri: "https://shop.example.com""#,
        ] {
            assert!(shown.contains(part), "{part} in {shown}");
        }
        // An empty address is left out; no folder, no username.
        let bare = format!(
            "{:?}",
            draft("X", None, None, None, Some(" ".into())).unwrap()
        );
        assert!(
            bare.contains("uris: []") && bare.contains("folder_id: None"),
            "{bare}"
        );
    }

    #[test]
    fn a_question_tells_items_of_the_same_name_apart() {
        let mut item = login("a", "Google", "pw");
        item.login.as_mut().unwrap().uris.push(LoginUri {
            uri: Zeroizing::new("https://mail.example.com".into()),
            match_kind: None,
            checksum: None,
        });
        let uris = &mut item.login.as_mut().unwrap().uris;
        uris.push(uris[0].clone());
        item.folder_id = Some("w".into());
        let folders = vec![Folder {
            id: "w".into(),
            name: "Work".into(),
        }];
        assert_eq!(hosts(&item), ["google.example.com", "mail.example.com"]);
        assert_eq!(
            described(&item, &folders),
            (
                "Google".into(),
                Some("google.example.com".into()),
                Some("Work".into())
            )
        );
    }

    #[test]
    fn secrets_come_only_from_logins_that_have_them() {
        let item = login("a", "Bank", "pw");
        assert_eq!(secret(&item, "get_password").unwrap().as_str(), "pw");
        assert_eq!(
            secret(&item, "get_username").unwrap().as_str(),
            "nyu@example.com"
        );
        assert!(secret(&item, "get_totp").is_err());
        let mut with_key = item.clone();
        with_key.login.as_mut().unwrap().totp = Some(Zeroizing::new("JBSWY3DPEHPK3PXP".into()));
        let totp: Value = serde_json::from_str(&secret(&with_key, "get_totp").unwrap()).unwrap();
        assert_eq!(totp["code"].as_str().unwrap().len(), 6);
        assert!(totp["secondsLeft"].as_u64().unwrap() >= 1);
        assert!(secret(&Item::new(ItemKind::Note), "get_password").is_err());
    }

    #[test]
    fn generated_passwords_follow_the_options() {
        let password = generate(Generate {
            length: Some(32),
            symbols: Some(false),
            ..Generate::default()
        })
        .unwrap();
        assert_eq!(password.len(), 32);
        assert!(password.chars().all(char::is_alphanumeric));
        let phrase = generate(Generate {
            passphrase: true,
            words: Some(4),
            separator: Some("_".into()),
            ..Generate::default()
        })
        .unwrap();
        assert_eq!(phrase.split('_').count(), 4);
        assert!(generate(Generate {
            length: Some(1000),
            ..Generate::default()
        })
        .is_err());
    }

    #[tokio::test]
    async fn the_handshake_and_the_tool_list() {
        let (app, dir) = app();
        let reply = handle(
            &app,
            None,
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": { "name": "Test\u{7}Client", "version": "1" },
                },
            })
            .to_string()
            .as_bytes(),
        )
        .await;
        let Reply::Status {
            code: 200,
            body: Some(body),
            session: Some(session),
            ..
        } = reply
        else {
            panic!("{reply:?}")
        };
        let body: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(body["result"]["serverInfo"]["name"], "uwulock");
        assert!(body["result"]["capabilities"]["tools"].is_object());

        // An unknown version gets the newest.
        let newest = call_json(
            &app,
            json!({ "jsonrpc": "2.0", "id": 2, "method": "initialize", "params": { "protocolVersion": "1999-01-01" } }),
        )
        .await;
        assert_eq!(newest["result"]["protocolVersion"], VERSIONS[0]);

        let initialized = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        let reply = handle(&app, Some(&session), initialized.to_string().as_bytes()).await;
        assert!(matches!(
            reply,
            Reply::Status {
                code: 202,
                body: None,
                ..
            }
        ));

        let list = call_json(
            &app,
            json!({ "jsonrpc": "2.0", "id": "x", "method": "tools/list" }),
        )
        .await;
        assert_eq!(list["id"], "x");
        let names: Vec<&str> = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, TOOLS);
        for tool in list["result"]["tools"].as_array().unwrap() {
            assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
        }

        let ping = call_json(&app, json!({ "jsonrpc": "2.0", "id": 3, "method": "ping" })).await;
        assert_eq!(ping["result"], json!({}));
        let unknown = call_json(
            &app,
            json!({ "jsonrpc": "2.0", "id": 4, "method": "resources/list" }),
        )
        .await;
        assert_eq!(unknown["error"]["code"], -32601);
        let batch = call_json(
            &app,
            json!([{ "jsonrpc": "2.0", "id": 5, "method": "ping" }]),
        )
        .await;
        assert_eq!(batch["error"]["code"], -32600);
        let garbage = handle(&app, None, b"{").await;
        assert!(matches!(garbage, Reply::Status { code: 400, .. }));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_locked_vault_answers_without_asking() {
        let (app, dir) = app();
        let status = call_json(
            &app,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "vault_status" } }),
        )
        .await;
        assert_eq!(
            status["result"]["content"][0]["text"],
            r#"{"locked":true,"entries":null,"weak":null,"reused":null}"#
        );
        for (tool, arguments) in [
            ("search_items", json!({ "query": "" })),
            ("get_password", json!({ "id": "a" })),
            ("update_password", json!({ "id": "a", "password": "x" })),
            ("create_login", json!({ "name": "x" })),
        ] {
            let answer = call_json(
                &app,
                json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": tool, "arguments": arguments } }),
            )
            .await;
            assert_eq!(answer["result"]["isError"], true, "{tool}");
            assert!(answer["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("locked"));
            assert!(app.mcp_request().is_none());
        }
        let generated = call_json(
            &app,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "generate_password", "arguments": { "length": 24 } } }),
        )
        .await;
        assert_eq!(
            generated["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .len(),
            24
        );
        let unknown = call_json(
            &app,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "delete_everything" } }),
        )
        .await;
        assert_eq!(unknown["error"]["code"], -32602);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn question(tool: &'static str) -> Ask {
        Ask {
            client: "Test".into(),
            tool,
            item: Some("Bank".into()),
            ..Ask::default()
        }
    }

    /// Waits (without a clock) until a question is up.
    async fn asked(app: &App) -> RequestView {
        loop {
            if let Some(request) = app.mcp_request() {
                return request;
            }
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn the_person_decides_once_per_call() {
        let (app, dir) = app();
        for (answer, expected) in [(Answer::Allow, true), (Answer::Deny, false)] {
            let asking = {
                let app = app.clone();
                tokio::spawn(async move { approve(&app, question("get_password"), ASK_FOR).await })
            };
            let request = asked(&app).await;
            assert_eq!(request.tool, "get_password");
            assert_eq!(request.item.as_deref(), Some("Bank"));
            assert_eq!(request.client, "Test");
            app.mcp_answer(request.id, answer).unwrap();
            assert_eq!(asking.await.unwrap(), expected);
            // Nothing is remembered, and an answer counts once.
            assert!(app.mcp_request().is_none());
            assert!(app.mcp_answer(request.id, Answer::Allow).is_err());
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_caller_that_goes_away_takes_its_question_along() {
        let (app, dir) = app();
        let asking = {
            let app = app.clone();
            tokio::spawn(async move { approve(&app, question("get_password"), ASK_FOR).await })
        };
        asked(&app).await;
        asking.abort();
        assert!(asking.await.is_err());
        assert!(app.mcp_request().is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn no_answer_in_time_is_a_no() {
        let (app, dir) = app();
        assert!(!approve(&app, question("get_totp"), Duration::ZERO).await);
        assert!(app.mcp_request().is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_lock_turns_every_question_down() {
        let (app, dir) = app();
        // A lock while the person looks voids their yes.
        let asking = {
            let app = app.clone();
            tokio::spawn(async move { approve(&app, question("get_password"), ASK_FOR).await })
        };
        let request = asked(&app).await;
        app.lock();
        app.mcp_answer(request.id, Answer::Allow).unwrap();
        assert!(!asking.await.unwrap());

        // The lock watch drops what waits.
        let asking = {
            let app = app.clone();
            tokio::spawn(async move { approve(&app, question("get_username"), ASK_FOR).await })
        };
        asked(&app).await;
        on_lock(&app);
        assert!(!asking.await.unwrap());
        assert!(app.mcp_request().is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn too_many_questions_are_turned_down_at_once() {
        let (app, dir) = app();
        let mut waiting = Vec::new();
        for _ in 0..MAX_PENDING {
            let app = app.clone();
            waiting.push(tokio::spawn(async move {
                approve(&app, question("get_password"), ASK_FOR).await
            }));
        }
        while app.mcp().asks.pending.lock().len() < MAX_PENDING {
            tokio::task::yield_now().await;
        }
        assert_eq!(asked(&app).await.waiting, MAX_PENDING - 1);
        assert!(!approve(&app, question("get_password"), ASK_FOR).await);
        on_lock(&app);
        for asking in waiting {
            assert!(!asking.await.unwrap());
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
