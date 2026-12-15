//! The vault, as the page sees it: the accounts, logging in, unlocking,
//! locking, syncing, the items and saving them.
//!
//! Secrets stay here. The list and an item's details carry names, usernames,
//! addresses and notes; a password, a card number, a hidden field or a
//! private key only goes to the page when someone clicks the eye
//! ([`reveal_field`]), and copying ([`copy_field`]) goes from here straight to
//! the clipboard. Editing works the same way round: the page sends back what
//! was typed, and what nobody touched is taken from the item that is already
//! here — so a password nobody looked at is never in the window.
//!
//! Several accounts live here at once — a Vaultwarden at home, one at work.
//! One of them is the open one; the others keep their own keys, their own
//! vault and their own session. Locking drops every decrypted value of every
//! account.

use crate::host::Host;
use crate::App;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uwulock_bitwarden::api::{parse_sync, PasswordLogin, TwoFactorAnswer};
use uwulock_bitwarden::crypto::{self, decrypt_user_key};
use uwulock_bitwarden::delta::UwuState;
use uwulock_bitwarden::uwu::{Canary, Info, UwuError};
use uwulock_bitwarden::vault::{Field, FieldKind, Item, ItemKind, LoginUri, Secret, WIFI_SSID};
use uwulock_bitwarden::wire;
use uwulock_bitwarden::{
    generator, passkey, totp, Client, Device, EncString, Error, Kdf, LoginOutcome, Server, Session,
    SymmetricKey, Vault,
};
use zeroize::Zeroizing;

use crate::account::{synced_from_cache, synced_to_cache, Account, Storage, Stored};
use crate::clipboard::Clipboard;
use crate::live::Live;

const SYNC_EVERY: Duration = Duration::from_secs(5 * 60);

/// An error as the page gets it: a kind to branch on, a message to show.
#[derive(Debug, Serialize)]
pub struct Failure {
    kind: &'static str,
    message: String,
}

impl Failure {
    pub fn new(kind: &'static str, message: impl Into<String>) -> Self {
        Failure {
            kind,
            message: message.into(),
        }
    }

    pub fn locked() -> Self {
        Failure::new("locked", "The vault is locked.")
    }

    pub fn kind(&self) -> &'static str {
        self.kind
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        let kind = match &error {
            Error::Network(_) => "network",
            Error::Server { .. } => "server",
            Error::Refused(_) => "refused",
            Error::SessionExpired => "session-expired",
            Error::Conflict => "conflict",
            Error::WrongKey => "wrong-password",
            Error::Crypto(_) => "crypto",
            Error::Unsupported(_) => "unsupported",
        };
        Failure::new(kind, error.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Failure>;

pub(crate) struct Unlocked {
    pub(crate) user_key: SymmetricKey,
    pub(crate) vault: Vault,
    session: Option<Session>,
    /// Items whose master password re-prompt was answered in this unlock.
    pub(crate) reprompt_ok: HashSet<String>,
    /// UwULock Server only: what it can do (`/uwu/v1/info`), asked at every
    /// sync. `None` for Bitwarden and Vaultwarden.
    pub(crate) info: Option<Info>,
    /// UwULock's own state from the delta sync: own icons, reminders, masked
    /// addresses, travel mode, badges.
    pub(crate) uwu: UwuState,
    /// The extras key, once something needed it.
    pub(crate) extras: Option<SymmetricKey>,
    /// What the extras opened in this unlock: icons, versions. Gone on lock.
    pub(crate) extras_cache: crate::extras::Cache,
    /// What the password check fetched and worked out in this unlock.
    pub(crate) health: crate::health::Cache,
    /// UwUSSH's and UwURDP's spaces, opened in this unlock.
    pub(crate) suite: crate::suite::Cache,
    /// The honeypot's canaries, to keep their items out of every autofill.
    /// Only in memory: their addresses stay off the disk.
    pub(crate) canaries: Vec<Canary>,
}

impl Unlocked {
    fn new(user_key: SymmetricKey, vault: Vault, session: Option<Session>) -> Self {
        Unlocked {
            user_key,
            vault,
            session,
            reprompt_ok: HashSet::new(),
            info: None,
            uwu: UwuState::default(),
            extras: None,
            extras_cache: Default::default(),
            health: Default::default(),
            suite: Default::default(),
            canaries: Vec::new(),
        }
    }

    /// Whether the server offers one of UwULock's features.
    pub(crate) fn has(&self, feature: &str) -> bool {
        self.info.as_ref().is_some_and(|info| info.has(feature))
    }
}

/// A login between the password and the two-step code.
struct PendingLogin {
    client: Arc<Client>,
    server: Server,
    email: String,
    kdf: Kdf,
    master_key: Zeroizing<[u8; 32]>,
    hash: Zeroizing<String>,
}

/// An SSO login after the browser came back with the code.
enum PendingSso {
    /// The code is in hand, but the account has two-step login: the code is
    /// sent again with the second step (the server uses it up only then).
    #[cfg_attr(target_os = "android", allow(dead_code))]
    Code {
        client: Arc<Client>,
        server: Server,
        code: Zeroizing<String>,
        code_verifier: Zeroizing<String>,
        redirect_uri: String,
        /// The address typed on the login screen, if any: the account's
        /// address only when the server's token doesn't say it.
        email_hint: Option<String>,
    },
    /// Logged in at the server; the master password opens the vault — or,
    /// for an account that came through SSO without keys, makes them.
    Password {
        client: Arc<Client>,
        server: Server,
        session: Box<Session>,
        email: String,
        new_account: bool,
        /// A new account's SSO organization and master password policy;
        /// `None` if the lookup failed (it is tried again with the password).
        organization: Option<uwulock_bitwarden::SsoOrganization>,
    },
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Security {
    auto_lock: Option<Duration>,
    pub(crate) clipboard: Option<Duration>,
    /// Lock when the screen locks or the computer goes to sleep.
    with_system: bool,
}

/// What went wrong for one account, as the account card shows it.
#[derive(Debug, Default, Clone)]
struct Trouble {
    sync_error: Option<String>,
    /// The server no longer accepts this device's session: log in again.
    session_expired: bool,
}

pub struct VaultState {
    storage: Storage,
    /// Every account on this device, in the order they are shown.
    accounts: Mutex<Vec<Stored>>,
    /// The one whose vault is on screen.
    active: Mutex<Option<String>>,
    /// The accounts that are open, by id. An account that was switched away
    /// from stays open until something locks it.
    pub(crate) unlocked: RwLock<HashMap<String, Unlocked>>,
    pending: Mutex<Option<PendingLogin>>,
    /// Only ever the state of the current SSO attempt (`sso_attempt`).
    pending_sso: Mutex<Option<PendingSso>>,
    /// Counts SSO attempts: a new one, a cancel and a password login move it
    /// on, which ends the wait of the one before and keeps anything it does
    /// later from landing in `pending_sso`.
    sso_attempt: tokio::sync::watch::Sender<u64>,
    syncing: Mutex<HashSet<String>>,
    troubles: Mutex<HashMap<String, Trouble>>,
    pub(crate) security: Mutex<Security>,
    /// The last thing the user did, by both clocks: the monotonic one stands
    /// still while a phone (or a laptop) sleeps, the wall clock doesn't.
    last_activity: Mutex<(Instant, SystemTime)>,
    pub(crate) clipboard: Arc<Clipboard>,
    live: Live,
    /// Moving a vault in (`moving`): dropped whenever the vault locks.
    pub(crate) moves: Arc<crate::moving::MoveState>,
    /// Counts up whenever an account locks or leaves: long work on an open
    /// vault (the password check) stops when it changes.
    locks: tokio::sync::watch::Sender<u64>,
    /// Set once by [`App::new`]: what forgets an account's biometric key.
    host: std::sync::OnceLock<Arc<dyn Host>>,
    /// Held from reading the offline copy to writing it back (and swapping
    /// in the vault opened from it): two writers never lose each other's change.
    cache_write: Mutex<()>,
}

impl VaultState {
    pub fn new(storage: Storage) -> Self {
        let accounts = storage.accounts();
        let active = storage
            .active()
            .or_else(|| accounts.first().map(|a| a.id.clone()));
        VaultState {
            storage,
            accounts: Mutex::new(accounts),
            active: Mutex::new(active),
            unlocked: RwLock::new(HashMap::new()),
            pending: Mutex::new(None),
            pending_sso: Mutex::new(None),
            sso_attempt: tokio::sync::watch::Sender::new(0),
            syncing: Mutex::new(HashSet::new()),
            troubles: Mutex::new(HashMap::new()),
            security: Mutex::new(Security {
                auto_lock: Some(Duration::from_secs(15 * 60)),
                clipboard: Some(Duration::from_secs(30)),
                with_system: true,
            }),
            last_activity: Mutex::new((Instant::now(), SystemTime::now())),
            clipboard: Arc::new(Clipboard::default()),
            live: Live::default(),
            moves: Arc::default(),
            locks: tokio::sync::watch::Sender::new(0),
            host: std::sync::OnceLock::new(),
            cache_write: Mutex::new(()),
        }
    }

    /// The host the clipboard and the biometrics go through ([`App::new`]).
    pub(crate) fn attach(&self, host: Arc<dyn Host>) {
        self.clipboard.attach(host.clone());
        let _ = self.host.set(host);
    }

    /// Changes whenever an account locks or leaves this device.
    pub(crate) fn locks(&self) -> tokio::sync::watch::Receiver<u64> {
        self.locks.subscribe()
    }

    fn note_lock(&self) {
        self.locks.send_modify(|n| *n = n.wrapping_add(1));
    }

    pub(crate) fn touch(&self) {
        *self.last_activity.lock() = (Instant::now(), SystemTime::now());
    }

    /// How long nothing was done, by whichever clock ran on longer.
    fn idle(&self) -> Duration {
        let (instant, wall) = *self.last_activity.lock();
        idle_for(instant.elapsed(), wall.elapsed().unwrap_or_default())
    }

    /// Locks when the auto-lock time has passed. Also asked the moment a
    /// phone app comes back to the screen (`phone`), not only every few
    /// seconds.
    pub(crate) fn lock_if_idle(&self) -> bool {
        if self.unlocked.read().is_empty() {
            return false;
        }
        let after = self.security.lock().auto_lock;
        let idle = self.idle();
        if !after.is_some_and(|after| idle >= after) {
            return false;
        }
        self.lock_now();
        tracing::info!("locked after {} idle minutes", idle.as_secs() / 60);
        true
    }

    fn device(&self) -> Device {
        Device::this_system(self.storage.device_id())
    }

    pub(crate) fn client(&self, server: Server) -> Result<Client> {
        Ok(Client::new(server, self.device())?)
    }

    /// The account on screen.
    fn active_id(&self) -> Result<String> {
        self.active
            .lock()
            .clone()
            .ok_or_else(|| Failure::new("logged-out", "No account on this device."))
    }

    pub(crate) fn account(&self, id: &str) -> Result<Account> {
        self.accounts
            .lock()
            .iter()
            .find(|stored| stored.id == id)
            .map(|stored| stored.account.clone())
            .ok_or_else(|| Failure::new("logged-out", "No such account on this device."))
    }

    pub(crate) fn active_account(&self) -> Result<(String, Account)> {
        let id = self.active_id()?;
        let account = self.account(&id)?;
        Ok((id, account))
    }

    /// The active account's id and its open vault's items, deleted ones
    /// too: for the platforms' passkey and login lists. `Ok(None)` while it
    /// is locked, `Err` without an account.
    pub fn active_items(&self) -> Result<Option<(String, Vec<Item>)>> {
        let (id, _) = self.active_account()?;
        // Canary items never go to a platform's login list.
        let items = self.unlocked.read().get(&id).map(|u| {
            u.vault
                .items
                .iter()
                .filter(|item| !crate::extras::is_canary(item, &u.canaries))
                .cloned()
                .collect()
        });
        Ok(items.map(|items| (id, items)))
    }

    /// Changes an account and writes it back to disk.
    pub(crate) fn update_account(&self, id: &str, change: impl FnOnce(&mut Account)) {
        let mut accounts = self.accounts.lock();
        let Some(stored) = accounts.iter_mut().find(|stored| stored.id == id) else {
            return;
        };
        change(&mut stored.account);
        if let Err(error) = self.storage.save_account(id, &stored.account) {
            tracing::warn!(%error, "couldn't save the account");
        }
    }

    fn trouble(&self, id: &str) -> Trouble {
        self.troubles.lock().get(id).cloned().unwrap_or_default()
    }

    fn set_trouble(&self, id: &str, trouble: Trouble) {
        self.troubles.lock().insert(id.to_string(), trouble);
    }

    /// The system locked or slept: locks everything, if the settings want
    /// that and anything is open. Whether it did.
    pub(crate) fn lock_for_system(&self) -> bool {
        if !self.security.lock().with_system {
            return false;
        }
        if self.unlocked.read().is_empty() {
            // An unlock under way must not open the vault after this.
            self.note_lock();
            return false;
        }
        self.lock_now();
        true
    }

    /// Locks every account: no key, no session, no clipboard.
    fn lock_now(&self) {
        {
            // Counted under the guard, so `open_unlocked` sees it before it inserts.
            let mut unlocked = self.unlocked.write();
            unlocked.clear();
            self.note_lock();
        }
        *self.pending.lock() = None;
        self.clipboard.clear_now();
        self.moves.forget();
    }

    /// Runs `f` on the open vault of the account on screen. Doesn't count as
    /// activity: the page polls (the one-time code, every second) and must not
    /// keep the vault open by that alone. Activity is what the user does —
    /// see [`touch`].
    fn with_unlocked<T>(&self, f: impl FnOnce(&mut Unlocked) -> Result<T>) -> Result<T> {
        let id = self.active_id().map_err(|_| Failure::locked())?;
        let mut guard = self.unlocked.write();
        let unlocked = guard.get_mut(&id).ok_or_else(Failure::locked)?;
        f(unlocked)
    }
}

/// For moving a vault in from Bitwarden (`moving`).
impl VaultState {
    pub(crate) fn storage(&self) -> &Storage {
        &self.storage
    }

    /// The user key of an open account.
    pub(crate) fn user_key_of(&self, id: &str) -> Result<SymmetricKey> {
        self.unlocked
            .read()
            .get(id)
            .map(|unlocked| unlocked.user_key.clone())
            .ok_or_else(Failure::locked)
    }

    /// Whether an open account's server offers one of UwULock's features.
    pub(crate) fn offers(&self, id: &str, feature: &str) -> bool {
        self.unlocked
            .read()
            .get(id)
            .is_some_and(|unlocked| unlocked.has(feature))
    }
}

// ── Status ─────────────────────────────────────────────────

/// One account in the switcher.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountBrief {
    id: String,
    label: String,
    email: String,
    name: Option<String>,
    server: String,
    server_kind: &'static str,
    /// Its vault is open — switching to it asks for nothing.
    unlocked: bool,
    active: bool,
    last_sync: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// `logged-out`, `locked` or `unlocked` — for the account on screen.
    state: &'static str,
    account_id: Option<String>,
    label: Option<String>,
    email: Option<String>,
    name: Option<String>,
    server: Option<String>,
    server_kind: Option<&'static str>,
    server_url: Option<String>,
    last_sync: Option<u64>,
    syncing: bool,
    sync_error: Option<String>,
    /// The server no longer accepts this device's session: log in again.
    session_expired: bool,
    /// Unlocking with Windows Hello or a phone's fingerprint or face:
    /// `null` where there is none, else whether it is on for this account.
    hello: Option<bool>,
    /// What it unlocks with (`crate::hello::kind`), for the words on screen.
    hello_kind: Option<String>,
    /// `realtime` or `hub` while changes from other devices arrive live;
    /// `null` while the app checks every few minutes instead.
    live: Option<&'static str>,
    /// Every account on this device, the open one included.
    accounts: Vec<AccountBrief>,
}

fn server_kind(server: &Server) -> &'static str {
    match server {
        Server::BitwardenUs => "bitwarden-us",
        Server::BitwardenEu => "bitwarden-eu",
        Server::SelfHosted { .. } => "self-hosted",
    }
}

fn status_of(state: &VaultState) -> Status {
    let accounts = state.accounts.lock().clone();
    let active = state.active.lock().clone();
    let open = state.unlocked.read();
    let syncing = state.syncing.lock().clone();
    let account = active
        .as_ref()
        .and_then(|id| accounts.iter().find(|stored| &stored.id == id))
        .map(|stored| stored.account.clone());
    let unlocked = active.as_ref().is_some_and(|id| open.contains_key(id));
    let trouble = active
        .as_ref()
        .map(|id| state.trouble(id))
        .unwrap_or_default();

    Status {
        state: match (&account, unlocked) {
            (None, _) => "logged-out",
            (Some(_), false) => "locked",
            (Some(_), true) => "unlocked",
        },
        account_id: account.as_ref().and(active.clone()),
        label: account.as_ref().map(Account::title),
        email: account.as_ref().map(|a| a.email.clone()),
        name: account.as_ref().and_then(|a| a.name.clone()),
        server: account.as_ref().map(|a| a.server.label()),
        server_kind: account.as_ref().map(|a| server_kind(&a.server)),
        server_url: account.as_ref().and_then(|a| match &a.server {
            Server::SelfHosted { url } => Some(url.clone()),
            _ => None,
        }),
        last_sync: account.as_ref().and_then(|a| a.last_sync),
        syncing: active.as_ref().is_some_and(|id| syncing.contains(id)),
        sync_error: trouble.sync_error,
        session_expired: trouble.session_expired,
        live: state.live.channel().filter(|_| unlocked),
        hello: crate::hello::available()
            .then(|| account.as_ref().is_some_and(|a| a.hello_user_key.is_some())),
        hello_kind: crate::hello::kind(),
        accounts: accounts
            .iter()
            .map(|stored| AccountBrief {
                label: stored.account.title(),
                email: stored.account.email.clone(),
                name: stored.account.name.clone(),
                server: stored.account.server.label(),
                server_kind: server_kind(&stored.account.server),
                unlocked: open.contains_key(&stored.id),
                active: active.as_deref() == Some(stored.id.as_str()),
                last_sync: stored.account.last_sync,
                id: stored.id.clone(),
            })
            .collect(),
    }
}

pub(crate) fn emit_status(app: &App) {
    let state = app.vault();
    app.emit("vault-status", status_of(state));
    // Whatever changed may change which account gets live updates.
    state.live.wake();
}

impl App {
    pub fn vault_status(&self) -> Status {
        let app = self.clone();
        let state = self.vault();
        // A phone's plugin answers only once the page is there: asked at its first look.
        #[cfg(mobile)]
        {
            static ASKED: std::sync::Once = std::sync::Once::new();
            ASKED.call_once(|| crate::hello::probe(&app));
        }
        #[cfg(desktop)]
        let _ = app;
        status_of(state)
    }
}

// ── Logging in ─────────────────────────────────────────────

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerInput {
    kind: String,
    #[serde(default)]
    url: Option<String>,
}

impl ServerInput {
    pub(crate) fn resolve(&self) -> Result<Server> {
        match self.kind.as_str() {
            "bitwarden-us" => Ok(Server::BitwardenUs),
            "bitwarden-eu" => Ok(Server::BitwardenEu),
            "self-hosted" => Ok(Server::self_hosted(
                self.url.as_deref().unwrap_or_default(),
            )?),
            other => Err(Failure::new(
                "invalid",
                format!("unknown server kind {other}"),
            )),
        }
    }
}

/// Where a login stands after a step.
#[derive(Debug, Serialize)]
#[serde(tag = "step", rename_all = "kebab-case")]
pub enum LoginStep {
    Done {
        status: Box<Status>,
    },
    #[serde(rename_all = "camelCase")]
    TwoFactor {
        methods: Vec<uwulock_bitwarden::TwoFactorMethod>,
        message: Option<String>,
    },
    NewDevice,
    /// SSO said who it is; the master password opens the vault, or — for a
    /// new account — is set now (`login_sso_password`).
    #[serde(rename_all = "camelCase")]
    SsoPassword {
        email: String,
        new_account: bool,
        /// What a new account's first master password has to be.
        policy: uwulock_bitwarden::sso::PasswordPolicy,
    },
}

fn derive(password: &str, email: &str, kdf: Kdf) -> Result<Zeroizing<[u8; 32]>> {
    Ok(crypto::master_key(password, email, kdf)?)
}

pub(crate) async fn derive_off_thread(
    password: Zeroizing<String>,
    email: String,
    kdf: Kdf,
) -> Result<Zeroizing<[u8; 32]>> {
    // Argon2 and 600 000 rounds of PBKDF2 take a moment; not on the IPC thread.
    crate::runtime::spawn_blocking(move || derive(&password, &email, kdf))
        .await
        .map_err(|e| Failure::new("crypto", e.to_string()))?
}

impl App {
    pub async fn login(
        &self,
        server: ServerInput,
        email: String,
        password: String,
    ) -> Result<LoginStep> {
        let app = self.clone();
        let state = self.vault();
        let password = Zeroizing::new(password);
        let email = crypto::normalize_email(&email);
        if email.is_empty() || !email.contains('@') {
            return Err(Failure::new(
                "invalid",
                "That doesn't look like an email address.",
            ));
        }
        let server = server.resolve()?;
        // A password login ends an SSO login that was still waiting.
        state.sso_end();
        let client = Arc::new(state.client(server.clone())?);
        let kdf = client.prelogin(&email).await?;
        state.refuse_weaker_kdf(&server, &email, kdf)?;
        let master_key = derive_off_thread(password.clone(), email.clone(), kdf).await?;
        let hash = Zeroizing::new(crypto::master_password_hash(&master_key, &password));
        *state.pending.lock() = Some(PendingLogin {
            client,
            server,
            email,
            kdf,
            master_key,
            hash,
        });
        login_step(&app, state, None, None).await
    }
}

impl App {
    pub async fn login_two_factor(
        &self,
        provider: u8,
        code: String,
        remember: bool,
    ) -> Result<LoginStep> {
        let app = self.clone();
        let state = self.vault();
        let answer = TwoFactorAnswer {
            provider,
            code,
            remember,
        };
        if matches!(*state.pending_sso.lock(), Some(PendingSso::Code { .. })) {
            return sso_step(state, Some(answer)).await;
        }
        login_step(&app, state, Some(answer), None).await
    }
}

impl App {
    pub async fn login_new_device(&self, code: String) -> Result<LoginStep> {
        let app = self.clone();
        let state = self.vault();
        login_step(&app, state, None, Some(code)).await
    }
}

impl App {
    pub async fn login_send_email(&self) -> Result<()> {
        let state = self.vault();
        if state.pending_sso.lock().is_some() {
            // The server's email for the second step wants the master password
            // hash, which an SSO login doesn't have yet.
            return Err(Failure::new(
                "unsupported",
                "An SSO login can't ask for the code by email. Use another method.",
            ));
        }
        let (client, email, hash) = {
            let pending = state.pending.lock();
            let pending = pending
                .as_ref()
                .ok_or_else(|| Failure::new("invalid", "No login in progress."))?;
            (
                pending.client.clone(),
                pending.email.clone(),
                pending.hash.clone(),
            )
        };
        client.send_email_code(&email, &hash).await?;
        Ok(())
    }
}

impl App {
    pub fn login_cancel(&self) {
        let state = self.vault();
        *state.pending.lock() = None;
        state.sso_end();
    }
}

/// How long the browser has for an SSO login: the server's state lasts ten minutes.
#[cfg_attr(target_os = "android", allow(dead_code))]
const SSO_TIMEOUT: Duration = Duration::from_secs(10 * 60);

fn sso_cancelled() -> Failure {
    Failure::new("cancelled", "The SSO login was cancelled.")
}

impl VaultState {
    /// Starts an SSO attempt, which ends the one before. Before any await,
    /// so a cancel right after the click is never lost.
    #[cfg_attr(target_os = "android", allow(dead_code))]
    fn sso_begin(&self) -> u64 {
        self.sso_attempt.send_modify(|attempt| *attempt += 1);
        *self.pending_sso.lock() = None;
        *self.sso_attempt.borrow()
    }

    /// Ends whatever SSO attempt there is: its wait stops, and nothing it
    /// does later lands. The count moves first, then the state goes, so an
    /// attempt that checked just before still has its write cleared.
    fn sso_end(&self) {
        self.sso_attempt.send_modify(|attempt| *attempt += 1);
        *self.pending_sso.lock() = None;
    }

    fn sso_current(&self, attempt: u64) -> bool {
        *self.sso_attempt.borrow() == attempt
    }

    /// Resolves once `attempt` is no longer the current one.
    #[cfg_attr(target_os = "android", allow(dead_code))]
    async fn sso_ended(&self, attempt: u64) {
        let mut attempts = self.sso_attempt.subscribe();
        let _ = attempts.wait_for(|current| *current != attempt).await;
    }

    /// Writes the SSO state of `attempt`; refused once another attempt, a
    /// cancel or a password login came.
    fn sso_put(&self, attempt: u64, value: Option<PendingSso>) -> Result<()> {
        let mut pending = self.pending_sso.lock();
        if !self.sso_current(attempt) {
            return Err(sso_cancelled());
        }
        *pending = value;
        Ok(())
    }
}

impl App {
    /// Logs in through the server's SSO provider (UwUAuth or another): the system
    /// browser goes to the server, the provider and back to a listener on
    /// `127.0.0.1`, which takes the code. Only self-hosted servers. Computers and
    /// iOS (the native app shows the page in an `ASWebAuthenticationSession`,
    /// which keeps the app awake); not Android yet.
    pub async fn login_sso(&self, server: ServerInput, email: Option<String>) -> Result<LoginStep> {
        let app = self.clone();
        let state = self.vault();
        #[cfg(target_os = "android")]
        {
            let _ = (app, state, server, email);
            Err(Failure::new(
                "unsupported",
                "SSO login isn't there on Android yet.",
            ))
        }
        #[cfg(not(target_os = "android"))]
        {
            use uwulock_bitwarden::sso::{self, Loopback, Start};

            let server = server.resolve()?;
            if !matches!(server, Server::SelfHosted { .. }) {
                return Err(Failure::new(
                    "unsupported",
                    "SSO login works with a self-hosted server.",
                ));
            }
            let email_hint = email
                .map(|email| crypto::normalize_email(&email))
                .filter(|email| email.contains('@'));
            // From here on a cancel (or a new attempt) ends this one.
            let attempt = state.sso_begin();
            *state.pending.lock() = None;
            let client = Arc::new(state.client(server.clone())?);
            let prepared = async {
                let sso_token = client.sso_prevalidate(sso::DEFAULT_IDENTIFIER).await?;
                let loopback = Loopback::bind().await?;
                Ok::<_, Error>((sso_token, loopback))
            };
            let (sso_token, loopback) = tokio::select! {
                prepared = prepared => prepared?,
                _ = state.sso_ended(attempt) => return Err(sso_cancelled()),
            };
            let start = Start::new(loopback.redirect_uri().to_string());
            let url = client.sso_authorize_url(&start, &sso_token);

            if !state.sso_current(attempt) {
                return Err(sso_cancelled());
            }
            app.host()
                .open_url(&url)
                .map_err(|e| Failure::new("io", format!("Couldn't open the browser: {e}")))?;
            let code = tokio::select! {
                code = loopback.wait(&start.state, SSO_TIMEOUT) => code?,
                _ = state.sso_ended(attempt) => return Err(sso_cancelled()),
            };
            state.sso_put(
                attempt,
                Some(PendingSso::Code {
                    client,
                    server,
                    code,
                    code_verifier: start.code_verifier.clone(),
                    redirect_uri: start.redirect_uri.clone(),
                    email_hint,
                }),
            )?;
            sso_step(state, None).await
        }
    }
}

/// Trades the code (again, with the second step when there is one).
///
/// No remember token goes with the first try: which account SSO logs into is
/// only known from the answer, and a token remembered for the address typed
/// on the login screen may belong to another one.
async fn sso_step(state: &VaultState, two_factor: Option<TwoFactorAnswer>) -> Result<LoginStep> {
    let (attempt, client, server, code, code_verifier, redirect_uri, email_hint) = {
        let pending = state.pending_sso.lock();
        let Some(PendingSso::Code {
            client,
            server,
            code,
            code_verifier,
            redirect_uri,
            email_hint,
        }) = pending.as_ref()
        else {
            return Err(Failure::new("invalid", "No SSO login in progress."));
        };
        // What is in `pending_sso` belongs to the current attempt.
        (
            *state.sso_attempt.borrow(),
            client.clone(),
            server.clone(),
            code.clone(),
            code_verifier.clone(),
            redirect_uri.clone(),
            email_hint.clone(),
        )
    };
    let outcome = client
        .login_sso(uwulock_bitwarden::SsoLogin {
            code: &code,
            code_verifier: &code_verifier,
            redirect_uri: &redirect_uri,
            two_factor,
            remember_token: None,
        })
        .await;
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(error) => {
            // A refused code is used up or ran out: start again. A network or
            // server error leaves it, and the same step can be tried again.
            if matches!(error, Error::Refused(_)) {
                state.sso_put(attempt, None)?;
            } else if !state.sso_current(attempt) {
                return Err(sso_cancelled());
            }
            return Err(error.into());
        }
    };
    match outcome {
        LoginOutcome::LoggedIn(session) => {
            let Some(email) = session.email().or(email_hint) else {
                state.sso_put(attempt, None)?;
                return Err(Failure::new(
                    "server",
                    "The server didn't say which account this is.",
                ));
            };
            let new_account = !session.has_master_password || session.protected_user_key.is_none();
            // A new account's first master password follows the server's
            // policy; shown now, checked again with the password.
            let organization = if new_account {
                client
                    .sso_organization(&session.access_token, &email)
                    .await
                    .ok()
            } else {
                None
            };
            let policy = organization
                .as_ref()
                .map(|organization| organization.policy)
                .unwrap_or_default();
            state.sso_put(
                attempt,
                Some(PendingSso::Password {
                    client,
                    server,
                    session: Box::new(session),
                    email: email.clone(),
                    new_account,
                    organization,
                }),
            )?;
            Ok(LoginStep::SsoPassword {
                email,
                new_account,
                policy,
            })
        }
        LoginOutcome::TwoFactor { methods, message } => {
            if !state.sso_current(attempt) {
                return Err(sso_cancelled());
            }
            Ok(LoginStep::TwoFactor { methods, message })
        }
        LoginOutcome::NewDeviceCode => {
            state.sso_put(attempt, None)?;
            Err(Failure::new(
                "unsupported",
                "The server wants a new-device code, which an SSO login can't give.",
            ))
        }
    }
}

impl App {
    /// The master password after an SSO login: it opens the account's key — or,
    /// for an account that has none yet, becomes its first master password (within
    /// the server's policy) and makes the keys (the server keeps only the hash and
    /// what is encrypted).
    pub async fn login_sso_password(&self, password: String) -> Result<LoginStep> {
        let app = self.clone();
        let state = self.vault();
        use uwulock_bitwarden::sso::{self, NewKeys};
        use uwulock_bitwarden::SetPassword;

        let password = Zeroizing::new(password);
        let (
            attempt,
            client,
            server,
            email,
            new_account,
            offered_kdf,
            protected,
            organization,
            token,
        ) = {
            let pending = state.pending_sso.lock();
            let Some(PendingSso::Password {
                client,
                server,
                session,
                email,
                new_account,
                organization,
            }) = pending.as_ref()
            else {
                return Err(Failure::new("invalid", "No SSO login in progress."));
            };
            (
                *state.sso_attempt.borrow(),
                client.clone(),
                server.clone(),
                email.clone(),
                *new_account,
                session.kdf,
                session.protected_user_key.clone(),
                organization.clone(),
                Zeroizing::new(session.access_token.clone()),
            )
        };

        let (kdf, master_key, hash, new_keys) = if new_account {
            let organization = match organization {
                Some(organization) => organization,
                None => client.sso_organization(&token, &email).await?,
            };
            let kdf = sso::kdf_for_new_password(offered_kdf);
            // Said at once, before the key derivation takes its moment.
            organization.policy.check(&password, &email)?;
            let (password, for_email, policy) =
                (password.clone(), email.clone(), organization.policy);
            let keys = crate::runtime::spawn_blocking(move || {
                NewKeys::make(&password, &for_email, kdf, &policy)
            })
            .await
            .map_err(|e| Failure::new("crypto", e.to_string()))??;
            if !state.sso_current(attempt) {
                return Err(sso_cancelled());
            }
            match client
                .set_password(&token, &keys, &organization.identifier)
                .await?
            {
                SetPassword::Set => {}
                SetPassword::AlreadySet => {
                    // Most likely an earlier try went through and its answer got
                    // lost: which keys the account has now, only a new login says.
                    state.sso_put(attempt, None)?;
                    return Err(Failure::new(
                        "sso-restart",
                        "This account has a master password already. Log in with SSO again.",
                    ));
                }
            }
            (
                kdf,
                keys.master_key.clone(),
                keys.master_password_hash.clone(),
                Some(keys),
            )
        } else {
            let kdf = match offered_kdf {
                Some(kdf) => kdf,
                None => client.prelogin(&email).await?,
            };
            state.refuse_weaker_kdf(&server, &email, kdf)?;
            let master_key = derive_off_thread(password.clone(), email.clone(), kdf).await?;
            // A wrong password is said here, and the login waits for the right one.
            let protected = protected.ok_or_else(|| {
                Failure::new("server", "The server didn't send the account's key.")
            })?;
            if decrypt_user_key(&master_key, &protected.parse::<EncString>()?).is_err() {
                return Err(Failure::new(
                    "wrong-password",
                    "The account's key didn't open with this master password.",
                ));
            }
            let hash = Zeroizing::new(crypto::master_password_hash(&master_key, &password));
            (kdf, master_key, hash, None)
        };

        let mut session = {
            let mut pending = state.pending_sso.lock();
            if !state.sso_current(attempt) {
                return Err(sso_cancelled());
            }
            match pending.take() {
                Some(PendingSso::Password { session, .. }) => session,
                other => {
                    *pending = other;
                    return Err(Failure::new("invalid", "No SSO login in progress."));
                }
            }
        };
        if let Some(keys) = &new_keys {
            session.protected_user_key = Some(keys.protected_user_key.clone());
            session.protected_private_key = Some(keys.encrypted_private_key.clone());
        }
        let pending = PendingLogin {
            client,
            server,
            email,
            kdf,
            master_key,
            hash,
        };
        finish_login(&app, state, pending, *session).await?;
        Ok(LoginStep::Done {
            status: Box::new(status_of(state)),
        })
    }
}

async fn login_step(
    app: &App,
    state: &VaultState,
    two_factor: Option<TwoFactorAnswer>,
    new_device_code: Option<String>,
) -> Result<LoginStep> {
    let (client, email, hash) = {
        let pending = state.pending.lock();
        let pending = pending
            .as_ref()
            .ok_or_else(|| Failure::new("invalid", "No login in progress."))?;
        (
            pending.client.clone(),
            pending.email.clone(),
            pending.hash.clone(),
        )
    };
    // A device remembered at an earlier two-step login skips the code — after
    // a restart, a lock or an ended session too: the token doesn't need the
    // user key. A code typed in goes instead of it.
    let remember_token = state.remembered_token(client.server(), &email);
    let sent_remembered = two_factor.is_none() && remember_token.is_some();
    let outcome = client
        .login(PasswordLogin {
            email: &email,
            password_hash: &hash,
            two_factor,
            remember_token: remember_token.as_deref().map(|s| s.as_str()),
            new_device_code: new_device_code.as_deref(),
        })
        .await?;
    match outcome {
        LoginOutcome::LoggedIn(session) => {
            let pending = state
                .pending
                .lock()
                .take()
                .ok_or_else(|| Failure::new("invalid", "No login in progress."))?;
            finish_login(app, state, pending, session).await?;
            Ok(LoginStep::Done {
                status: Box::new(status_of(state)),
            })
        }
        LoginOutcome::TwoFactor { methods, message } => {
            // The server didn't take the remembered token (it ran out, or the
            // device was forgotten there): the code is asked once more, and
            // "remember this device" brings a new token.
            if sent_remembered {
                state.drop_remember_token(client.server(), &email);
            }
            Ok(LoginStep::TwoFactor { methods, message })
        }
        LoginOutcome::NewDeviceCode => Ok(LoginStep::NewDevice),
    }
}

async fn finish_login(
    app: &App,
    state: &VaultState,
    pending: PendingLogin,
    session: Session,
) -> Result<()> {
    let protected = session
        .protected_user_key
        .clone()
        .ok_or_else(|| Failure::new("server", "The server didn't send the account's key."))?;
    let user_key = decrypt_user_key(&pending.master_key, &protected.parse::<EncString>()?)
        .map_err(|_| {
            Failure::new(
                "crypto",
                "The account's key didn't open with this master password.",
            )
        })?;
    drop(pending.master_key);

    // The same account may already be on this device: logging in again after
    // the session expired keeps its folder, its label and its remember token.
    let id = state.storage.id_for(&pending.server, &pending.email);
    let previous = state.account(&id).ok();
    // A new token from the server replaces the old one; without one the old
    // one stays (its own file, or — from before 0.5.0-beta.2 — sealed in the
    // account, which the user key just opened).
    let previous_remember = previous
        .as_ref()
        .filter(|_| state.storage.load_remember_token(&id).is_none())
        .and_then(|account| Account::unseal(&account.protected_remember_token, &user_key));
    let new_remember = session.remember_token.clone().or(previous_remember);
    let previous_hello = previous
        .as_ref()
        .and_then(|account| account.hello_user_key.clone());
    // Which extras key it took stays too, so a change is still noticed.
    let previous_extras = previous
        .as_ref()
        .and_then(|account| account.extras_key_id.clone());
    let previous_suite_device = previous.as_ref().and_then(|account| account.suite_device);

    let mut account = Account {
        version: 1,
        server: pending.server.clone(),
        email: pending.email.clone(),
        name: None,
        label: previous.and_then(|account| account.label),
        kdf: pending.kdf,
        protected_user_key: protected,
        protected_refresh_token: session
            .refresh_token
            .as_ref()
            .map(|t| Account::seal(t, &user_key)),
        protected_remember_token: None,
        last_sync: None,
        hello_user_key: previous_hello,
        extras_key_id: previous_extras,
        suite_device: previous_suite_device,
    };

    // The first sync right away, so the vault isn't empty on arrival.
    let text = pending.client.sync(&session.access_token).await?;
    let sync = parse_sync(&text)?;
    let vault = Vault::open(&sync, &user_key)?;
    account.name = sync.profile.name.clone().filter(|n| !n.is_empty());
    account.last_sync = Some(now());

    state
        .storage
        .save_account(&id, &account)
        .map_err(|e| Failure::new("io", format!("Couldn't save the account: {e}")))?;
    if let Some(token) = &new_remember {
        if let Err(error) = state.storage.save_remember_token(&id, token) {
            tracing::warn!(%error, "couldn't keep the remember token");
        }
    }
    if let Err(error) = state.storage.save_cache(&id, &text) {
        tracing::warn!(%error, "couldn't cache the vault");
    }
    let _ = state.storage.set_active(Some(&id));
    {
        let mut accounts = state.accounts.lock();
        match accounts.iter_mut().find(|stored| stored.id == id) {
            Some(stored) => stored.account = account,
            None => accounts.push(Stored {
                id: id.clone(),
                account,
            }),
        }
    }
    state
        .unlocked
        .write()
        .insert(id.clone(), Unlocked::new(user_key, vault, Some(session)));
    *state.active.lock() = Some(id.clone());
    state.set_trouble(&id, Trouble::default());
    state.touch();
    tracing::info!(server = %pending.server.label(), "logged in");
    emit_status(app);
    // A UwULock Server's own state and the cursor come with its delta sync,
    // which the first sync above wasn't; the same sync learns its features.
    if matches!(pending.server, Server::SelfHosted { .. }) {
        spawn_sync(app.clone());
    }
    Ok(())
}

// ── Unlocking and locking ──────────────────────────────────

impl App {
    pub async fn unlock(&self, password: String) -> Result<Status> {
        let app = self.clone();
        let state = self.vault();
        let password = Zeroizing::new(password);
        let locks = *state.locks().borrow();
        let (id, account) = state.active_account()?;
        let protected: EncString = account.protected_user_key.parse()?;

        let master_key =
            derive_off_thread(password.clone(), account.email.clone(), account.kdf).await?;
        let user_key = match decrypt_user_key(&master_key, &protected) {
            Ok(key) => key,
            Err(_) => {
                // The key derivation may have changed on another device since the
                // last sync. Ask the server, briefly, and try once more.
                let retry = match state.client(account.server.clone()) {
                    Ok(client) => tokio::time::timeout(
                        Duration::from_secs(8),
                        client.prelogin(&account.email),
                    )
                    .await
                    .ok()
                    .and_then(|r| r.ok())
                    .filter(|kdf| *kdf != account.kdf),
                    Err(_) => None,
                };
                let Some(kdf) = retry else {
                    return Err(Failure::new(
                        "wrong-password",
                        "The master password is wrong.",
                    ));
                };
                let master_key =
                    derive_off_thread(password.clone(), account.email.clone(), kdf).await?;
                let key = decrypt_user_key(&master_key, &protected)
                    .map_err(|_| Failure::new("wrong-password", "The master password is wrong."))?;
                state.update_account(&id, |account| account.kdf = kdf);
                key
            }
        };

        open_unlocked(&app, state, id, user_key, locks)?;
        Ok(status_of(state))
    }
}

/// The user key is open: the vault comes from the copy on this device, the
/// sync follows in the back. `locks`: the lock count when unlocking began; a
/// lock since (the screen locked while the key was derived) wins, and the key goes.
fn open_unlocked(
    app: &App,
    state: &VaultState,
    id: String,
    user_key: SymmetricKey,
    locks: u64,
) -> Result<()> {
    state.adopt_sealed_remember_token(&id, &user_key);
    let cached = state.storage.load_cache(&id);
    let vault = match &cached {
        Some(text) => match parse_sync(text).and_then(|sync| Vault::open(&sync, &user_key)) {
            Ok(vault) => vault,
            Err(error) => {
                tracing::warn!(%error, "the cached vault didn't open");
                Vault::default()
            }
        },
        None => Vault::default(),
    };
    let mut unlocked = Unlocked::new(user_key, vault, None);
    if let Some(synced) = cached
        .as_deref()
        .and_then(|text| synced_from_cache(text, &unlocked.user_key))
    {
        unlocked.uwu = synced.uwu;
    }
    {
        let mut open = state.unlocked.write();
        if *state.locks().borrow() != locks {
            return Err(Failure::locked());
        }
        open.insert(id, unlocked);
    }
    state.touch();
    tracing::info!("unlocked");
    emit_status(app);
    spawn_sync(app.clone());
    Ok(())
}

impl App {
    /// Unlocking with Windows Hello or a phone's fingerprint or face, for an
    /// account where it is on. `prompt`: the phone's dialog, in the page's words.
    pub async fn unlock_with_hello(&self, prompt: Option<crate::hello::Prompt>) -> Result<Status> {
        let app = self.clone();
        let state = self.vault();
        let locks = *state.locks().borrow();
        let (id, account) = state.active_account()?;
        let sealed = account.hello_user_key.clone().ok_or_else(|| {
            Failure::new(
                "unsupported",
                "Unlocking without the master password isn't on for this account.",
            )
        })?;
        // A copy with the old, fixed challenge: dropped, with its Hello key.
        if crate::hello::is_outdated(&sealed) {
            state.update_account(&id, |account| account.hello_user_key = None);
            let account_id = id.clone();
            let host = app.host().clone();
            let _ = crate::runtime::spawn_blocking(move || {
                crate::hello::forget(host.as_ref(), &account_id)
            })
            .await;
            emit_status(&app);
        }
        let account_id = id.clone();
        let prompt = prompt.unwrap_or_default();
        let host = app.host().clone();
        let opened = crate::runtime::spawn_blocking(move || {
            crate::hello::open(host.as_ref(), &account_id, &sealed, &prompt)
        })
        .await
        .map_err(|e| Failure::new("hello", e.to_string()))?;
        let user_key = match opened {
            Ok(key) => key,
            Err(failure) => {
                // A finger or face enrolled since: the phone threw its key away.
                if failure.kind() == "biometric-changed" {
                    state.update_account(&id, |account| account.hello_user_key = None);
                    emit_status(&app);
                }
                return Err(failure);
            }
        };
        // The copy on this device must open with it; a key from before a
        // rotation elsewhere doesn't, and then the master password is needed.
        // The private key in it is under the user key, MAC and all.
        let private_key = state
            .storage
            .load_cache(&id)
            .and_then(|text| parse_sync(&text).ok())
            .and_then(|sync| sync.profile.private_key);
        if let Some(private_key) = private_key {
            if private_key
                .parse::<EncString>()
                .and_then(|e| e.decrypt(&user_key))
                .is_err()
            {
                state.update_account(&id, |account| account.hello_user_key = None);
                return Err(Failure::new(
                    "hello",
                    "The account's key has changed. Unlock with the master password and switch \
                 it on again.",
                ));
            }
        }
        open_unlocked(&app, state, id, user_key, locks)?;
        Ok(status_of(state))
    }
}

impl App {
    /// Switches unlocking with Windows Hello (or a phone's fingerprint or face)
    /// on or off for the account on screen. On needs the vault open (the user
    /// key is sealed for it) and asks the system once.
    pub async fn set_hello(
        &self,
        enabled: bool,
        prompt: Option<crate::hello::Prompt>,
    ) -> Result<Status> {
        let app = self.clone();
        let state = self.vault();
        let id = state.active_id()?;
        if !enabled {
            state.update_account(&id, |account| account.hello_user_key = None);
            let account_id = id.clone();
            let host = app.host().clone();
            let _ = crate::runtime::spawn_blocking(move || {
                crate::hello::forget(host.as_ref(), &account_id)
            })
            .await;
            emit_status(&app);
            return Ok(status_of(state));
        }
        if !crate::hello::available() {
            return Err(Failure::new(
            "unsupported",
            "Neither Windows Hello, Touch ID nor a fingerprint or face is set up on this device.",
        ));
        }
        let user_key = state.with_unlocked(|u| Ok(u.user_key.clone()))?;
        let account_id = id.clone();
        let prompt = prompt.unwrap_or_default();
        let host = app.host().clone();
        let sealed = crate::runtime::spawn_blocking(move || {
            crate::hello::seal(host.as_ref(), &account_id, &user_key, &prompt)
        })
        .await
        .map_err(|e| Failure::new("hello", e.to_string()))??;
        state.update_account(&id, |account| account.hello_user_key = Some(sealed));
        emit_status(&app);
        Ok(status_of(state))
    }
}

impl App {
    /// Locks every account at once — one click, nothing left open behind it.
    pub fn lock(&self) {
        let app = self.clone();
        let state = self.vault();
        state.lock_now();
        tracing::info!("locked");
        emit_status(&app);
    }
}

impl App {
    /// Logging out: that account, its session and its cached vault leave this
    /// device. Without an id it's the account on screen; the others stay.
    pub fn logout(&self, id: Option<String>) -> Result<Status> {
        let app = self.clone();
        let state = self.vault();
        let id = match id {
            Some(id) => id,
            None => state.active_id()?,
        };
        state.log_out(&id)?;
        // The AutoFill extension's passkey list of this account goes with it.
        #[cfg(any(target_os = "ios", target_os = "macos"))]
        crate::passkeys::apple::forget(&app, &id);
        tracing::info!("logged out");
        emit_status(&app);
        Ok(status_of(state))
    }
}

impl VaultState {
    /// The remember token this device has for that account, if any — open
    /// or locked, after a restart or an ended session alike. Logging out is
    /// the only thing that forgets it on purpose. A token from before
    /// 0.5.0-beta.2, still sealed under the user key, only while unlocked.
    fn remembered_token(&self, server: &Server, email: &str) -> Option<Zeroizing<String>> {
        let stored = self.accounts.lock().iter().find_map(|stored| {
            (stored.account.email == email && &stored.account.server == server)
                .then(|| stored.clone())
        })?;
        if let Some(token) = self.storage.load_remember_token(&stored.id) {
            return Some(token);
        }
        let unlocked = self.unlocked.read();
        Account::unseal(
            &stored.account.protected_remember_token,
            &unlocked.get(&stored.id)?.user_key,
        )
    }

    /// The server no longer takes the account's remember token.
    fn drop_remember_token(&self, server: &Server, email: &str) {
        let id = self.accounts.lock().iter().find_map(|stored| {
            (stored.account.email == email && &stored.account.server == server)
                .then(|| stored.id.clone())
        });
        let Some(id) = id else { return };
        if let Err(error) = self.storage.forget_remember_token(&id) {
            tracing::warn!(%error, "couldn't remove the remember token");
        }
        if self
            .account(&id)
            .is_ok_and(|a| a.protected_remember_token.is_some())
        {
            self.update_account(&id, |account| account.protected_remember_token = None);
        }
    }

    /// A remember token from before 0.5.0-beta.2, sealed under the user key,
    /// moves into its own file once the user key is open — so the next login
    /// finds it even while the vault is locked.
    fn adopt_sealed_remember_token(&self, id: &str, user_key: &SymmetricKey) {
        let Ok(account) = self.account(id) else {
            return;
        };
        if account.protected_remember_token.is_none() {
            return;
        }
        if self.storage.load_remember_token(id).is_none() {
            let Some(token) = Account::unseal(&account.protected_remember_token, user_key) else {
                return;
            };
            if let Err(error) = self.storage.save_remember_token(id, &token) {
                tracing::warn!(%error, "couldn't move the remember token");
                return;
            }
        }
        self.update_account(id, |account| account.protected_remember_token = None);
    }

    /// Logging in again to an account this device knows: the server doesn't
    /// get to ask for a cheaper key derivation than the one stored from the
    /// last login, or the hash sent next would be that much easier to guess
    /// the master password from. Whoever lowered it on purpose removes the
    /// account here and adds it again; a first login takes what the server
    /// says, within `Kdf::check` and `Kdf::check_ceilings`.
    fn refuse_weaker_kdf(&self, server: &Server, email: &str, kdf: Kdf) -> Result<()> {
        let accounts = self.accounts.lock();
        let known = accounts
            .iter()
            .find(|stored| &stored.account.server == server && stored.account.email == email);
        match known {
            Some(stored) if kdf.is_weaker_than(&stored.account.kdf) => Err(Failure::new(
                "weaker-kdf",
                format!(
                    "The server asks for a weaker key derivation ({kdf:?}) than this \
                     account's last login used ({:?}).",
                    stored.account.kdf
                ),
            )),
            _ => Ok(()),
        }
    }

    /// Removes one account from this device. The id comes from the page, so
    /// it has to be one of the accounts first: nothing else is ever handed to
    /// `Storage::forget`.
    fn log_out(&self, id: &str) -> Result<()> {
        if self.account(id)?.hello_user_key.is_some() {
            if let Some(host) = self.host.get() {
                crate::hello::forget(host.as_ref(), id);
            }
        }
        {
            let mut unlocked = self.unlocked.write();
            unlocked.remove(id);
            self.note_lock();
        }
        *self.pending.lock() = None;
        self.clipboard.clear_now();
        let on_screen = self.active.lock().as_deref() == Some(id);
        self.moves.forget_for(id, on_screen);
        self.storage
            .forget(id)
            .map_err(|e| Failure::new("io", format!("Couldn't remove the account: {e}")))?;
        self.accounts.lock().retain(|stored| stored.id != id);
        self.troubles.lock().remove(id);
        if self.active.lock().as_deref() == Some(id) {
            let next = self.accounts.lock().first().map(|stored| stored.id.clone());
            let _ = self.storage.set_active(next.as_deref());
            *self.active.lock() = next;
        }
        Ok(())
    }
}

impl App {
    /// Brings another account's vault on screen. One that is still open shows up
    /// straight away; one that isn't asks for its master password.
    pub fn switch_account(&self, id: String) -> Result<Status> {
        let app = self.clone();
        let state = self.vault();
        state.account(&id)?;
        state.touch();
        let _ = state.storage.set_active(Some(&id));
        *state.active.lock() = Some(id.clone());
        emit_status(&app);
        if state.unlocked.read().contains_key(&id) {
            // Its vault may be a few minutes old; bring it up to date in the back.
            spawn_sync(app.clone());
        }
        Ok(status_of(state))
    }
}

impl App {
    /// What an account is called in the switcher. An empty name goes back to the
    /// server's address.
    pub fn rename_account(&self, id: String, label: String) -> Result<Status> {
        let app = self.clone();
        let state = self.vault();
        state.account(&id)?;
        let label = label.trim().to_string();
        state.update_account(&id, |account| {
            account.label = (!label.is_empty()).then_some(label)
        });
        emit_status(&app);
        Ok(status_of(state))
    }
}

impl App {
    pub fn touch(&self) {
        let state = self.vault();
        state.touch();
    }
}

impl App {
    pub fn set_security(
        &self,
        auto_lock_minutes: Option<u32>,
        clipboard_seconds: Option<u32>,
        lock_with_system: Option<bool>,
    ) {
        let state = self.vault();
        *state.security.lock() = Security {
            with_system: lock_with_system.unwrap_or(true),
            auto_lock: auto_lock_minutes
                .filter(|m| *m > 0)
                .map(|m| Duration::from_secs(u64::from(m.min(24 * 60)) * 60)),
            clipboard: clipboard_seconds
                .filter(|s| *s > 0)
                .map(|s| Duration::from_secs(u64::from(s.min(600)))),
        };
    }
}

// ── Live updates ───────────────────────────────────────────

impl VaultState {
    pub(crate) fn live(&self) -> &Live {
        &self.live
    }

    /// The account to listen for — the one on screen, open, with a session
    /// the server still takes — and whether its server has the realtime
    /// channel.
    pub(crate) fn live_target(&self) -> Option<(String, bool)> {
        let id = self.active.lock().clone()?;
        if self.trouble(&id).session_expired {
            return None;
        }
        let realtime = self.unlocked.read().get(&id)?.has("realtime");
        Some((id, realtime))
    }

    /// What a live channel connects with: the server, a token, the cursor of
    /// the offline copy, this device's id. A session the server refuses is
    /// marked, so nobody keeps knocking.
    pub(crate) async fn live_credentials(
        &self,
        id: &str,
    ) -> Result<(Server, Zeroizing<String>, Option<String>, String)> {
        let account = self.account(id)?;
        let token = match access_token(self, id).await {
            Ok(token) => token,
            Err(failure) => {
                if failure.kind == "session-expired" {
                    let mut trouble = self.trouble(id);
                    trouble.session_expired = true;
                    self.set_trouble(id, trouble);
                }
                return Err(failure);
            }
        };
        let cursor = self.storage.load_cache(id).and_then(|text| {
            let value: Value = serde_json::from_str(&text).ok()?;
            value
                .get("uwuLock")?
                .get("cursor")?
                .as_str()
                .map(str::to_string)
        });
        Ok((account.server, token, cursor, self.storage.device_id()))
    }

    /// The server refused the access token itself: the next call gets a new
    /// one from the refresh token.
    pub(crate) fn forget_access_token(&self, id: &str) {
        if let Some(unlocked) = self.unlocked.write().get_mut(id) {
            unlocked.session = None;
        }
    }

    /// The server ended this device's session: the account locks, keeps
    /// nothing decrypted, and asks for a new login.
    pub(crate) fn session_ended(&self, id: &str) {
        self.unlocked.write().remove(id);
        self.note_lock();
        let on_screen = self.active.lock().as_deref() == Some(id);
        if on_screen {
            *self.pending.lock() = None;
            self.clipboard.clear_now();
        }
        self.moves.forget_for(id, on_screen);
        let mut trouble = self.trouble(id);
        trouble.session_expired = true;
        self.set_trouble(id, trouble);
    }
}

// ── Sync ───────────────────────────────────────────────────

impl App {
    pub async fn sync_now(&self) -> Result<Status> {
        let app = self.clone();
        let state = self.vault();
        state.touch();
        sync(&app).await?;
        Ok(status_of(state))
    }
}

fn spawn_sync(app: App) {
    crate::runtime::spawn(async move {
        if let Err(error) = sync(&app).await {
            tracing::warn!(kind = error.kind, message = %error.message, "sync failed");
        }
    });
}

/// A sync of one account in the back — the live channel's, which knows
/// which account it listens for.
pub(crate) fn spawn_sync_of(app: App, id: String) {
    crate::runtime::spawn(async move {
        if let Err(error) = sync_account(&app, &id).await {
            tracing::warn!(kind = error.kind, message = %error.message, "sync failed");
        }
    });
}

async fn sync(app: &App) -> Result<()> {
    let id = app.vault().active_id()?;
    sync_account(app, &id).await
}

pub(crate) async fn sync_account(app: &App, id: &str) -> Result<()> {
    let state = app.vault();
    // One sync per account at a time.
    if !state.syncing.lock().insert(id.to_string()) {
        return Ok(());
    }
    emit_status(app);
    let result = sync_inner(state, id).await;
    state.syncing.lock().remove(id);
    match &result {
        Ok(()) => state.set_trouble(id, Trouble::default()),
        Err(error) if error.kind == "locked" => {}
        Err(error) => state.set_trouble(
            id,
            Trouble {
                sync_error: Some(error.message.clone()),
                session_expired: error.kind == "session-expired",
            },
        ),
    }
    emit_status(app);
    if result.is_ok() {
        app.emit("vault-changed", ());
    }
    result
}

/// A token this account can use right now, renewed from the refresh token
/// when the old one is about to run out.
pub(crate) async fn access_token(state: &VaultState, id: &str) -> Result<Zeroizing<String>> {
    let account = state.account(id)?;
    let (user_key, access) = {
        let unlocked = state.unlocked.read();
        let unlocked = unlocked.get(id).ok_or_else(Failure::locked)?;
        let access = unlocked
            .session
            .as_ref()
            .filter(|s| !s.is_expiring())
            .map(|s| s.access_token.clone());
        (unlocked.user_key.clone(), access)
    };
    if let Some(token) = access {
        return Ok(token);
    }
    let client = state.client(account.server.clone())?;
    let refresh = Account::unseal(&account.protected_refresh_token, &user_key)
        .ok_or(Error::SessionExpired)?;
    let session = client.refresh(&refresh).await?;
    let token = session.access_token.clone();
    // Keep a new refresh token, if the server rotated it.
    if let Some(new) = session
        .refresh_token
        .as_ref()
        .filter(|t| t.as_str() != refresh.as_str())
    {
        let sealed = Account::seal(new, &user_key);
        state.update_account(id, |account| account.protected_refresh_token = Some(sealed));
    }
    if let Some(unlocked) = state.unlocked.write().get_mut(id) {
        unlocked.session = Some(session);
    }
    Ok(token)
}

async fn sync_inner(state: &VaultState, id: &str) -> Result<()> {
    let account = state.account(id)?;
    let access = access_token(state, id).await?;
    let client = state.client(account.server.clone())?;
    let user_key = {
        let unlocked = state.unlocked.read();
        unlocked
            .get(id)
            .ok_or_else(Failure::locked)?
            .user_key
            .clone()
    };

    // UwULock Server says what it can do; the others don't answer.
    let info = client.uwu_info().await.unwrap_or(None);
    let (text, uwu) = if info.as_ref().is_some_and(|i| i.has("delta-sync")) {
        let synced = delta_sync(state, id, &client, &access, &user_key).await?;
        (synced_to_cache(&synced, &user_key), synced.uwu)
    } else {
        (client.sync(&access).await?, UwuState::default())
    };
    // Best effort: on a failure the canaries known so far stay.
    let canaries = match &info {
        Some(info) if info.has("honeypot") => client.canaries(&access).await.ok().map(|c| c.data),
        _ => Some(Vec::new()),
    };
    let sync = parse_sync(&text)?;
    let vault = Vault::open(&sync, &user_key)?;
    let _cache_write = state.cache_write.lock();
    state
        .storage
        .save_cache(id, &text)
        .map_err(|e| Failure::new("io", format!("Couldn't cache the vault: {e}")))?;
    state.update_account(id, |stored| {
        stored.last_sync = Some(now());
        stored.name = sync.profile.name.clone().filter(|n| !n.is_empty());
        // The master password changed elsewhere: the next unlock takes the new one.
        if let Some(key) = sync
            .profile
            .key
            .clone()
            .filter(|k| *k != stored.protected_user_key)
        {
            stored.protected_user_key = key;
        }
    });
    if let Some(unlocked) = state.unlocked.write().get_mut(id) {
        unlocked.vault = vault;
        // What an admin switched off stays in the offline copy, not on screen.
        unlocked.uwu = match &info {
            Some(info) => uwu.honouring(info),
            None => uwu,
        };
        if info.is_none() {
            unlocked.extras = None;
        }
        unlocked.info = info;
        if let Some(canaries) = canaries {
            unlocked.canaries = canaries;
        }
    }
    Ok(())
}

/// UwULock Server's delta sync: what changed since the cursor kept with the
/// offline copy, merged into it; everything, when there is no cursor or the
/// server can't serve it (`reset`). Pages until the server has no more.
async fn delta_sync(
    state: &VaultState,
    id: &str,
    client: &Client,
    access: &str,
    user_key: &SymmetricKey,
) -> Result<uwulock_bitwarden::delta::Synced> {
    let mut synced = state
        .storage
        .load_cache(id)
        .and_then(|text| synced_from_cache(&text, user_key))
        .unwrap_or_default();
    // No page limit from the server's side, but not an endless loop either.
    for _ in 0..1000 {
        let page = match client.uwu_sync(access, synced.cursor.as_deref()).await {
            Ok(page) => page,
            // A cursor the server can't read: drop it, start over.
            Err(error) if error.code() == Some("invalid") && synced.cursor.is_some() => {
                tracing::info!("the server didn't take the sync cursor; syncing everything");
                synced.cursor = None;
                continue;
            }
            Err(error) => return Err(Error::from(error).into()),
        };
        if !synced.apply(&page)? {
            return Ok(synced);
        }
    }
    Err(Failure::new(
        "server",
        "The server kept sending more changes.",
    ))
}

/// Auto-lock and the periodic sync.
pub(crate) fn start(app: &App) {
    let app = app.clone();
    crate::runtime::spawn(async move {
        let mut last_sync = Instant::now();
        loop {
            tokio::time::sleep(Duration::from_secs(10)).await;
            let state = app.vault();
            if state.unlocked.read().is_empty() {
                continue;
            }
            if state.lock_if_idle() {
                emit_status(&app);
                continue;
            }
            // Only the account on screen: the others come up to date when
            // someone switches to them.
            let expired = state
                .active_id()
                .map(|id| state.trouble(&id).session_expired)
                .unwrap_or(true);
            // Live updates make the regular check unnecessary.
            let live = state.live.channel().is_some();
            if last_sync.elapsed() >= SYNC_EVERY && !expired && !live {
                last_sync = Instant::now();
                spawn_sync(app.clone());
            }
        }
    });
}

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The moment, as Bitwarden writes dates: `2026-09-23T12:30:00.000Z`. Saved
/// items carry one, for the password history and the trash.
pub(crate) fn iso_now() -> String {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    iso_from_unix(since.as_secs(), since.subsec_millis())
}

pub(crate) fn iso_from_unix(seconds: u64, millis: u32) -> String {
    let days = (seconds / 86_400) as i64;
    let rest = seconds % 86_400;
    // Days since the epoch to a calendar date, counting from March so leap
    // days land at the end of the year (Howard Hinnant's civil_from_days).
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        rest / 3600,
        (rest / 60) % 60,
        rest % 60
    )
}

// ── Items ──────────────────────────────────────────────────

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Overview {
    folders: Vec<uwulock_bitwarden::vault::Folder>,
    collections: Vec<uwulock_bitwarden::vault::Collection>,
    organizations: Vec<uwulock_bitwarden::vault::Organization>,
    skipped: usize,
}

impl App {
    pub fn vault_overview(&self) -> Result<Overview> {
        let state = self.vault();
        state.with_unlocked(|u| {
            Ok(Overview {
                folders: u.vault.folders.clone(),
                collections: u.vault.collections.clone(),
                organizations: u.vault.organizations.clone(),
                skipped: u.vault.skipped,
            })
        })
    }
}

fn text(value: &Option<Secret>) -> Option<String> {
    value
        .as_ref()
        .map(|s| s.to_string())
        .filter(|s| !s.trim().is_empty())
}

/// The host of an address, for the list: `github.com` from `https://github.com/login`.
pub(crate) fn host_of(uri: &str) -> Option<String> {
    let with_scheme = if uri.contains("://") {
        uri.to_string()
    } else {
        format!("https://{uri}")
    };
    url::Url::parse(&with_scheme)
        .ok()?
        .host_str()
        .map(|h| h.trim_start_matches("www.").to_string())
}

fn last_four(number: &str) -> String {
    let digits: String = number.chars().filter(char::is_ascii_digit).collect();
    digits[digits.len().saturating_sub(4)..].to_string()
}

fn subtitle(item: &Item) -> Option<String> {
    if item.is_wifi() {
        return item
            .field_value(WIFI_SSID)
            .map(|ssid| ssid.trim().to_string())
            .filter(|ssid| !ssid.is_empty());
    }
    match item.kind {
        ItemKind::Login => item.login.as_ref().and_then(|l| {
            text(&l.username).or_else(|| l.uris.first().and_then(|u| host_of(&u.uri)))
        }),
        ItemKind::Card => item.card.as_ref().map(|c| {
            let brand = text(&c.brand).unwrap_or_default();
            match c.number.as_ref() {
                Some(n) if !n.is_empty() => format!("{brand} *{}", last_four(n)).trim().to_string(),
                _ => brand,
            }
        }),
        ItemKind::Identity => item.identity.as_ref().and_then(|i| {
            let name = [text(&i.first_name), text(&i.last_name)]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" ");
            (!name.is_empty())
                .then_some(name)
                .or_else(|| text(&i.email))
        }),
        ItemKind::SshKey => item.ssh_key.as_ref().and_then(|s| text(&s.fingerprint)),
        ItemKind::Note => None,
    }
    .filter(|s| !s.is_empty())
}

/// The kind the page shows: one of the vault's, or one of UwULock's own on
/// top of a secure note (`wifi`, docs/wifi.md). Saved, it is a note again.
#[derive(Debug, Serialize, PartialEq)]
#[serde(untagged)]
pub enum ShownKind {
    Vault(ItemKind),
    Own(&'static str),
}

impl ShownKind {
    pub fn of(item: &Item) -> ShownKind {
        match item.own_type() {
            Some(own) => ShownKind::Own(own),
            None => ShownKind::Vault(item.kind),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemSummary {
    id: String,
    kind: ShownKind,
    name: String,
    subtitle: Option<String>,
    host: Option<String>,
    favorite: bool,
    folder_id: Option<String>,
    organization_id: Option<String>,
    collection_ids: Vec<String>,
    deleted: bool,
    reprompt: bool,
    /// The organisation hides this item's passwords from this member: they
    /// can't go into a Send.
    view_password: bool,
    has_totp: bool,
    has_password: bool,
    has_username: bool,
    broken: bool,
    revision_date: Option<String>,
}

fn summary(item: &Item) -> ItemSummary {
    let login = item.login.as_ref();
    ItemSummary {
        id: item.id.clone(),
        kind: ShownKind::of(item),
        name: item.name.to_string(),
        subtitle: subtitle(item),
        host: login.and_then(|l| l.uris.iter().find_map(|u| host_of(&u.uri))),
        favorite: item.favorite,
        folder_id: item.folder_id.clone(),
        organization_id: item.organization_id.clone(),
        collection_ids: item.collection_ids.clone(),
        deleted: item.deleted,
        reprompt: item.reprompt,
        view_password: item.view_password,
        has_totp: login.is_some_and(|l| l.totp.as_ref().is_some_and(|t| !t.is_empty())),
        has_password: login.is_some_and(|l| l.password.as_ref().is_some_and(|p| !p.is_empty())),
        has_username: login.is_some_and(|l| l.username.as_ref().is_some_and(|u| !u.is_empty())),
        broken: item.broken,
        revision_date: item.revision_date.clone(),
    }
}

impl App {
    pub fn vault_items(&self) -> Result<Vec<ItemSummary>> {
        let state = self.vault();
        state.with_unlocked(|u| Ok(u.vault.items.iter().map(summary).collect()))
    }
}

fn find<'a>(unlocked: &'a Unlocked, id: &str) -> Result<&'a Item> {
    unlocked
        .vault
        .item(id)
        .ok_or_else(|| Failure::new("not-found", "This item isn't in the vault any more."))
}

/// The identity fields, in the order they're shown, and whether each is sensitive.
const IDENTITY_FIELDS: &[(&str, bool)] = &[
    ("title", false),
    ("firstName", false),
    ("middleName", false),
    ("lastName", false),
    ("username", false),
    ("company", false),
    ("email", false),
    ("phone", false),
    ("address1", false),
    ("address2", false),
    ("address3", false),
    ("postalCode", false),
    ("city", false),
    ("state", false),
    ("country", false),
    ("ssn", true),
    ("passportNumber", true),
    ("licenseNumber", true),
];

fn identity_value<'a>(item: &'a Item, name: &str) -> Option<&'a Secret> {
    let i = item.identity.as_ref()?;
    match name {
        "title" => i.title.as_ref(),
        "firstName" => i.first_name.as_ref(),
        "middleName" => i.middle_name.as_ref(),
        "lastName" => i.last_name.as_ref(),
        "username" => i.username.as_ref(),
        "company" => i.company.as_ref(),
        "email" => i.email.as_ref(),
        "phone" => i.phone.as_ref(),
        "address1" => i.address1.as_ref(),
        "address2" => i.address2.as_ref(),
        "address3" => i.address3.as_ref(),
        "postalCode" => i.postal_code.as_ref(),
        "city" => i.city.as_ref(),
        "state" => i.state.as_ref(),
        "country" => i.country.as_ref(),
        "ssn" => i.ssn.as_ref(),
        "passportNumber" => i.passport_number.as_ref(),
        "licenseNumber" => i.license_number.as_ref(),
        _ => None,
    }
}

fn present(value: &Option<Secret>) -> bool {
    value.as_ref().is_some_and(|v| !v.is_empty())
}

impl App {
    /// An item's details, secrets left out: they come one by one through
    /// [`reveal_field`]. An item with a master password re-prompt only says so
    /// until the prompt was answered.
    pub fn vault_item(&self, id: String) -> Result<Value> {
        let state = self.vault();
        state.with_unlocked(|u| {
            let item = find(u, &id)?;
            let summary = summary(item);
            if item.reprompt && !u.reprompt_ok.contains(&id) {
                return Ok(json!({ "summary": summary, "locked": true }));
            }
            let login = item.login.as_ref().map(|l| {
                json!({
                    "username": text(&l.username),
                    "hasPassword": present(&l.password),
                    "hasTotp": present(&l.totp),
                    "passwordRevisionDate": l.password_revision_date,
                    "uris": l.uris.iter().map(|u| json!({
                        "uri": u.uri.to_string(),
                        "match": u.match_kind,
                        "host": host_of(&u.uri),
                        "openable": u.uri.starts_with("http://") || u.uri.starts_with("https://"),
                    })).collect::<Vec<_>>(),
                    "passkeys": l.passkey_count(),
                })
            });
            let card = item.card.as_ref().map(|c| {
            json!({
                "cardholderName": text(&c.cardholder_name),
                "brand": text(&c.brand),
                "numberEnding": c.number.as_ref().filter(|n| !n.is_empty()).map(|n| last_four(n)),
                "expMonth": text(&c.exp_month),
                "expYear": text(&c.exp_year),
                "hasCode": present(&c.code),
            })
        });
            let identity = item.identity.as_ref().map(|_| {
                IDENTITY_FIELDS
                    .iter()
                    .filter_map(|(name, sensitive)| {
                        let value = identity_value(item, name).filter(|v| !v.is_empty())?;
                        Some(json!({
                            "name": name,
                            "sensitive": sensitive,
                            "value": if *sensitive { None } else { Some(value.to_string()) },
                        }))
                    })
                    .collect::<Vec<_>>()
            });
            let ssh = item.ssh_key.as_ref().map(|s| {
                json!({
                    "publicKey": text(&s.public_key),
                    "fingerprint": text(&s.fingerprint),
                    "hasPrivateKey": present(&s.private_key),
                })
            });
            let fields = item
                .fields
                .iter()
                .enumerate()
                .map(|(index, f)| {
                    let kind = f.kind;
                    json!({
                        "index": index,
                        "name": text(&f.name),
                        "kind": kind,
                        "value": match kind {
                            FieldKind::Text | FieldKind::Boolean => text(&f.value),
                            _ => None,
                        },
                        "hasValue": present(&f.value),
                    })
                })
                .collect::<Vec<_>>();
            let history = item
                .password_history
                .iter()
                .enumerate()
                .map(|(index, h)| json!({ "index": index, "lastUsed": h.last_used }))
                .collect::<Vec<_>>();
            Ok(json!({
                "summary": summary,
                "locked": false,
                "notes": text(&item.notes),
                "login": login,
                "card": card,
                "identity": identity,
                "sshKey": ssh,
                "fields": fields,
                "passwordHistory": history,
                "attachments": item.attachments,
                "creationDate": item.creation_date,
            }))
        })
    }
}

impl App {
    pub async fn verify_reprompt(&self, id: String, password: String) -> Result<()> {
        let state = self.vault();
        let password = Zeroizing::new(password);
        let (account_id, account) = state.active_account()?;
        let master_key = derive_off_thread(password, account.email.clone(), account.kdf).await?;
        let protected: EncString = account.protected_user_key.parse()?;
        decrypt_user_key(&master_key, &protected)
            .map_err(|_| Failure::new("wrong-password", "The master password is wrong."))?;
        // The account the password was checked for, even if another became active meanwhile.
        let mut unlocked = state.unlocked.write();
        let unlocked = unlocked.get_mut(&account_id).ok_or_else(Failure::locked)?;
        unlocked.reprompt_ok.insert(id);
        Ok(())
    }
}

/// A single value of an item, by name: `password`, `username`, `notes`,
/// `uri:<n>`, `card-number`, `card-code`, `card-name`, `card-expiry`,
/// `identity:<name>`, `ssh-private`, `ssh-public`, `ssh-fingerprint`,
/// `field:<n>`, `history:<n>`, `totp` (the current code), `totp-next` (the
/// code of the next period), `totp-secret` (the stored key, for the editor).
fn value_of(unlocked: &Unlocked, id: &str, field: &str) -> Result<Zeroizing<String>> {
    let item = find(unlocked, id)?;
    if item.reprompt && !unlocked.reprompt_ok.contains(id) {
        return Err(Failure::new(
            "reprompt",
            "This item asks for the master password first.",
        ));
    }
    let missing = || Failure::new("not-found", "This item has no such value.");
    let clone = |v: Option<&Secret>| v.filter(|v| !v.is_empty()).cloned().ok_or_else(missing);
    let index = |prefix: &str| -> Result<usize> {
        field
            .strip_prefix(prefix)
            .and_then(|n| n.parse().ok())
            .ok_or_else(missing)
    };
    let login = item.login.as_ref();
    let card = item.card.as_ref();
    let ssh = item.ssh_key.as_ref();
    match field {
        "username" => clone(login.and_then(|l| l.username.as_ref())),
        "password" => clone(login.and_then(|l| l.password.as_ref())),
        "totp-secret" => clone(login.and_then(|l| l.totp.as_ref())),
        "totp" => {
            let secret = clone(login.and_then(|l| l.totp.as_ref()))?;
            Ok(totp::Totp::parse(&secret)?.now().0)
        }
        "totp-next" => {
            let secret = clone(login.and_then(|l| l.totp.as_ref()))?;
            totp::Totp::parse(&secret)?
                .shown_next_at(now())
                .ok_or_else(missing)
        }
        "notes" => clone(item.notes.as_ref()),
        "card-number" => clone(card.and_then(|c| c.number.as_ref())),
        "card-code" => clone(card.and_then(|c| c.code.as_ref())),
        "card-name" => clone(card.and_then(|c| c.cardholder_name.as_ref())),
        "card-expiry" => {
            let c = card.ok_or_else(missing)?;
            let month = text(&c.exp_month).unwrap_or_default();
            let year = text(&c.exp_year).unwrap_or_default();
            if month.is_empty() && year.is_empty() {
                return Err(missing());
            }
            Ok(Zeroizing::new(format!("{:0>2}/{year}", month)))
        }
        "ssh-private" => clone(ssh.and_then(|s| s.private_key.as_ref())),
        "ssh-public" => clone(ssh.and_then(|s| s.public_key.as_ref())),
        "ssh-fingerprint" => clone(ssh.and_then(|s| s.fingerprint.as_ref())),
        _ if field.starts_with("uri:") => clone(
            login
                .and_then(|l| l.uris.get(index("uri:").ok()?))
                .map(|u| &u.uri),
        ),
        _ if field.starts_with("field:") => clone(
            item.fields
                .get(index("field:")?)
                .and_then(|f| f.value.as_ref()),
        ),
        _ if field.starts_with("history:") => clone(
            item.password_history
                .get(index("history:")?)
                .map(|h| &h.password),
        ),
        _ if field.starts_with("identity:") => {
            clone(identity_value(item, field.trim_start_matches("identity:")))
        }
        _ => Err(missing()),
    }
}

/// Runs `f` on one item of the open vault, once its re-prompt (if it has
/// one) was answered — for what reads several of its secrets at once, like
/// joining a Wi-Fi network (`wifi`).
pub(crate) fn with_item<T>(
    state: &VaultState,
    id: &str,
    f: impl FnOnce(&Item) -> Result<T>,
) -> Result<T> {
    state.with_unlocked(|u| {
        let item = find(u, id)?;
        if item.reprompt && !u.reprompt_ok.contains(id) {
            return Err(Failure::new(
                "reprompt",
                "This item asks for the master password first.",
            ));
        }
        f(item)
    })
}

impl App {
    pub fn reveal_field(&self, id: String, field: String) -> Result<String> {
        let state = self.vault();
        state.touch();
        state.with_unlocked(|u| Ok(value_of(u, &id, &field)?.to_string()))
    }
}

impl App {
    pub fn copy_field(&self, id: String, field: String) -> Result<()> {
        let state = self.vault();
        state.touch();
        let value = state.with_unlocked(|u| value_of(u, &id, &field))?;
        let clear = state.security.lock().clipboard;
        state
            .clipboard
            .copy(&value, clear)
            .map_err(|e| Failure::new("clipboard", e))
    }
}

impl App {
    /// A generated password, copied the same way as a vault value.
    pub fn copy_generated(&self, text: String) -> Result<()> {
        let state = self.vault();
        let text = Zeroizing::new(text);
        let clear = state.security.lock().clipboard;
        state
            .clipboard
            .copy(&text, clear)
            .map_err(|e| Failure::new("clipboard", e))
    }
}

impl App {
    /// Text that isn't secret (the AutoFill protocol): copied as it is, without
    /// the clearing and, on iOS, able to reach other devices.
    pub fn copy_text(&self, text: String) -> Result<()> {
        let state = self.vault();
        state
            .clipboard
            .copy_plain(&text)
            .map_err(|e| Failure::new("clipboard", e))
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TotpCode {
    code: String,
    remaining: u64,
    period: u64,
    /// The code of the next period; `show_next` in its last
    /// [`totp::NEXT_CODE_WINDOW`] seconds ("Nächster: 123 456"). Copied with
    /// `copy_field(id, "totp-next")`.
    next: String,
    show_next: bool,
}

impl App {
    /// A scanned QR code's two-step keys (`otpauth://totp/…`, or Google
    /// Authenticator's export with several), for a new login or the
    /// authenticator key of one being edited. Needs no unlocked vault.
    pub fn scan_otp(&self, text: String) -> Result<uwulock_core::otp_scan::Scan> {
        let text = Zeroizing::new(text);
        uwulock_core::otp_scan::read(&text)
            .ok_or_else(|| Failure::new("not-otp", "This QR code holds no authenticator key."))
    }
}

impl App {
    pub fn totp_code(&self, id: String) -> Result<TotpCode> {
        let state = self.vault();
        state.with_unlocked(|u| {
            let item = find(u, &id)?;
            if item.reprompt && !u.reprompt_ok.contains(&id) {
                return Err(Failure::new(
                    "reprompt",
                    "This item asks for the master password first.",
                ));
            }
            let secret = item
                .login
                .as_ref()
                .and_then(|l| l.totp.as_ref())
                .ok_or_else(|| Failure::new("not-found", "No authenticator key."))?;
            let codes = totp::Totp::parse(secret)?.codes_at(now());
            Ok(TotpCode {
                show_next: codes.show_next(),
                code: codes.code.to_string(),
                next: codes.next.to_string(),
                remaining: codes.remaining,
                period: codes.period,
            })
        })
    }
}

#[derive(Debug, Serialize)]
pub struct Generated {
    password: String,
    bits: u32,
    /// The length it has: more than asked for when the minimums need more.
    length: usize,
    /// What the minimums of the sets that are on add up to.
    required: usize,
}

impl App {
    /// A password; the options' minimums (`minLowercase`, `minUppercase`,
    /// `minNumber`, `minSpecial`) raise the length, and are refused (`invalid`)
    /// beyond 128 characters.
    pub fn generate_password(&self, options: generator::Options) -> Result<Generated> {
        options
            .check()
            .map_err(|e| Failure::new("invalid", e.to_string()))?;
        let password = generator::password(&options);
        Ok(Generated {
            bits: generator::password_entropy_bits(&options),
            password: password.to_string(),
            length: options.effective_length(),
            required: options.required(),
        })
    }
}

// ── Passkeys ───────────────────────────────────────────────

impl App {
    /// An item's passkeys for its details, nothing secret:
    /// `[{index, readable, credentialId, rpId, rpName, userName,
    /// userDisplayName, creationDate, discoverable}]`.
    pub fn item_passkeys(&self, id: String) -> Result<Vec<passkey::PasskeyInfo>> {
        let state = self.vault();
        state.with_unlocked(|u| {
            let item = find(u, &id)?;
            if item.reprompt && !u.reprompt_ok.contains(&id) {
                return Err(Failure::new(
                    "reprompt",
                    "This item asks for the master password first.",
                ));
            }
            let key = u.vault.item_key(item, &u.user_key)?;
            Ok(passkey::list(item, key))
        })
    }
}

impl App {
    /// Deletes an item's passkey at `index` — only if it still is the one
    /// `credential_id` names (its credential id, or for an unreadable one its
    /// `fingerprint`; else `conflict`) — and saves the item.
    pub async fn delete_passkey(
        &self,
        id: String,
        index: usize,
        credential_id: Option<String>,
    ) -> Result<()> {
        let app = self.clone();
        let state = self.vault();
        let (account_id, _) = state.active_account()?;
        let mut trial = prepare(state, &account_id, &id)?;
        let key = state.with_unlocked(|u| Ok(u.vault.item_key(&trial, &u.user_key)?.clone()))?;
        let refused = |e: Error| match e {
            Error::Refused(_) => Failure::new("not-found", "This item has no such passkey."),
            other => other.into(),
        };
        passkey::remove(&mut trial, &key, index, credential_id.as_deref()).map_err(refused)?;
        try_change_item(&app, state, &id, move |item| {
            passkey::remove(item, &key, index, credential_id.as_deref()).map_err(refused)
        })
        .await?;
        tracing::info!("a passkey deleted");
        Ok(())
    }
}

// ── Saving ─────────────────────────────────────────────────
//
// The editor sends back what was typed. A value it never had — a password
// nobody looked at, a card number, a hidden field — comes as `null`, and then
// the one already here is kept; `""` clears it. So editing a name doesn't need
// the password to pass through the window.

/// A value the editor may have left alone.
type Keep = Option<String>;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Draft {
    kind: ItemKind,
    name: String,
    #[serde(default)]
    notes: Keep,
    #[serde(default)]
    favorite: bool,
    #[serde(default)]
    reprompt: bool,
    #[serde(default)]
    folder_id: Option<String>,
    #[serde(default)]
    login: Option<LoginDraft>,
    #[serde(default)]
    card: Option<CardDraft>,
    /// The identity's fields by name; a name that isn't in here keeps its value.
    #[serde(default)]
    identity: Option<std::collections::BTreeMap<String, String>>,
    #[serde(default)]
    ssh_key: Option<SshKeyDraft>,
    #[serde(default)]
    fields: Vec<FieldDraft>,
    /// The item's revision the editor started from: when the item changed
    /// since (a sync from another device), saving would undo that change.
    #[serde(default)]
    revision_date: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoginDraft {
    #[serde(default)]
    username: Keep,
    #[serde(default)]
    password: Keep,
    #[serde(default)]
    totp: Keep,
    #[serde(default)]
    uris: Vec<UriDraft>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UriDraft {
    uri: String,
    #[serde(default, rename = "match")]
    match_kind: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CardDraft {
    #[serde(default)]
    cardholder_name: Keep,
    #[serde(default)]
    brand: Keep,
    #[serde(default)]
    number: Keep,
    #[serde(default)]
    exp_month: Keep,
    #[serde(default)]
    exp_year: Keep,
    #[serde(default)]
    code: Keep,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SshKeyDraft {
    #[serde(default)]
    private_key: Keep,
    #[serde(default)]
    public_key: Keep,
    #[serde(default)]
    fingerprint: Keep,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FieldDraft {
    #[serde(default)]
    name: Option<String>,
    kind: FieldKind,
    #[serde(default)]
    value: Keep,
    /// Which field of the item this one was before. Carries the value the
    /// editor never saw, and where a linked field points.
    #[serde(default)]
    from: Option<usize>,
}

fn secret_of(value: String) -> Option<Secret> {
    (!value.is_empty()).then(|| Zeroizing::new(value))
}

/// `null` keeps what is there, a value replaces it, `""` clears it.
fn apply_keep(field: &mut Option<Secret>, value: Keep) {
    if let Some(value) = value {
        *field = secret_of(value);
    }
}

fn apply_draft(item: &mut Item, draft: Draft, now: &str) -> Result<()> {
    if draft.revision_date.is_some() && draft.revision_date != item.revision_date {
        return Err(Failure::new(
            "conflict",
            "This item changed elsewhere since the editor opened.",
        ));
    }
    item.name = Zeroizing::new(draft.name.trim().to_string());
    apply_keep(&mut item.notes, draft.notes);
    item.favorite = draft.favorite;
    item.reprompt = draft.reprompt;
    item.folder_id = draft.folder_id.filter(|id| !id.is_empty());

    if let Some(login) = draft.login {
        let old_uris = item
            .login
            .as_ref()
            .map(|l| l.uris.clone())
            .unwrap_or_default();
        let current = item
            .login
            .as_mut()
            .ok_or_else(|| Failure::new("invalid", "This item isn't a login."))?;
        apply_keep(&mut current.username, login.username);
        apply_keep(&mut current.totp, login.totp);
        current.uris = login
            .uris
            .into_iter()
            .filter(|u| !u.uri.trim().is_empty())
            .map(|u| {
                let uri = u.uri.trim().to_string();
                LoginUri {
                    // An address that didn't change keeps the checksum the
                    // server made for it; a changed one has none any more.
                    checksum: old_uris
                        .iter()
                        .find(|old| old.uri.as_str() == uri)
                        .and_then(|old| old.checksum.clone()),
                    uri: Zeroizing::new(uri),
                    match_kind: u.match_kind.filter(|m| *m <= 5),
                }
            })
            .collect();
        // Last, because it writes the history.
        if let Some(password) = login.password {
            item.set_password(Zeroizing::new(password), now);
        }
    }

    if let Some(card) = draft.card {
        let current = item
            .card
            .as_mut()
            .ok_or_else(|| Failure::new("invalid", "This item isn't a card."))?;
        apply_keep(&mut current.cardholder_name, card.cardholder_name);
        apply_keep(&mut current.brand, card.brand);
        apply_keep(&mut current.number, card.number);
        apply_keep(&mut current.exp_month, card.exp_month);
        apply_keep(&mut current.exp_year, card.exp_year);
        apply_keep(&mut current.code, card.code);
    }

    if let Some(values) = draft.identity {
        if item.identity.is_none() {
            return Err(Failure::new("invalid", "This item isn't an identity."));
        }
        for (name, _) in IDENTITY_FIELDS {
            let Some(value) = values.get(*name) else {
                continue;
            };
            let value = secret_of(value.trim().to_string());
            let identity = item.identity.as_mut().expect("checked above");
            match *name {
                "title" => identity.title = value,
                "firstName" => identity.first_name = value,
                "middleName" => identity.middle_name = value,
                "lastName" => identity.last_name = value,
                "username" => identity.username = value,
                "company" => identity.company = value,
                "email" => identity.email = value,
                "phone" => identity.phone = value,
                "address1" => identity.address1 = value,
                "address2" => identity.address2 = value,
                "address3" => identity.address3 = value,
                "postalCode" => identity.postal_code = value,
                "city" => identity.city = value,
                "state" => identity.state = value,
                "country" => identity.country = value,
                "ssn" => identity.ssn = value,
                "passportNumber" => identity.passport_number = value,
                "licenseNumber" => identity.license_number = value,
                _ => {}
            }
        }
    }

    if let Some(ssh) = draft.ssh_key {
        let current = item
            .ssh_key
            .as_mut()
            .ok_or_else(|| Failure::new("invalid", "This item isn't an SSH key."))?;
        apply_keep(&mut current.private_key, ssh.private_key);
        apply_keep(&mut current.public_key, ssh.public_key);
        apply_keep(&mut current.fingerprint, ssh.fingerprint);
    }

    let old_fields = item.fields.clone();
    item.fields = draft
        .fields
        .into_iter()
        .map(|field| {
            let old = field.from.and_then(|index| old_fields.get(index));
            Field {
                name: field.name.and_then(secret_of),
                value: match field.value {
                    Some(value) => secret_of(value),
                    None => old.and_then(|old| old.value.clone()),
                },
                kind: field.kind,
                linked_id: old
                    .filter(|_| field.kind == FieldKind::Linked)
                    .and_then(|old| old.linked_id),
            }
        })
        .collect();
    Ok(())
}

/// What a write changed, for the cached vault. Applying it here keeps the
/// list and the details right away, without waiting for the next sync.
pub(crate) enum Patch {
    Cipher(Value),
    Trash(String),
    RemoveCipher(String),
    Folder(Value),
    RemoveFolder(String),
}

/// The value of `name`, whatever case the server spells it in.
fn entry<'a>(value: &'a Value, name: &str) -> Option<&'a Value> {
    let object = value.as_object()?;
    object
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value)
}

pub(crate) fn entry_id(value: &Value) -> Option<&str> {
    entry(value, "id")?.as_str()
}

/// The `ciphers` or `folders` list of a sync, made if it isn't there.
fn list_mut<'a>(sync: &'a mut Value, name: &str) -> Option<&'a mut Vec<Value>> {
    let object = sync.as_object_mut()?;
    let key = object
        .keys()
        .find(|key| key.eq_ignore_ascii_case(name))
        .cloned()
        .unwrap_or_else(|| name.to_string());
    object
        .entry(key)
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
}

fn set_field(value: &mut Value, name: &str, to: Value) {
    let Some(object) = value.as_object_mut() else {
        return;
    };
    let key = object
        .keys()
        .find(|key| key.eq_ignore_ascii_case(name))
        .cloned()
        .unwrap_or_else(|| name.to_string());
    object.insert(key, to);
}

/// Writes the change into the cached sync and opens the vault again from it.
pub(crate) fn patch_cache(state: &VaultState, account_id: &str, patch: Patch) -> Result<()> {
    let _cache_write = state.cache_write.lock();
    let Some(text) = state.storage.load_cache(account_id) else {
        // Nothing cached yet; the next sync brings everything anyway.
        return Ok(());
    };
    let mut sync: Value = serde_json::from_str(&text)
        .map_err(|e| Failure::new("io", format!("The cached vault doesn't parse: {e}")))?;
    match patch {
        Patch::Cipher(cipher) => {
            let Some(id) = entry_id(&cipher).map(str::to_string) else {
                return Ok(());
            };
            let ciphers = list_mut(&mut sync, "ciphers").ok_or_else(broken_cache)?;
            match ciphers
                .iter()
                .position(|c| entry_id(c) == Some(id.as_str()))
            {
                Some(index) => ciphers[index] = cipher,
                None => ciphers.push(cipher),
            }
        }
        Patch::Trash(id) => {
            let ciphers = list_mut(&mut sync, "ciphers").ok_or_else(broken_cache)?;
            if let Some(cipher) = ciphers
                .iter_mut()
                .find(|c| entry_id(c) == Some(id.as_str()))
            {
                set_field(cipher, "deletedDate", json!(iso_now()));
            }
        }
        Patch::RemoveCipher(id) => {
            let ciphers = list_mut(&mut sync, "ciphers").ok_or_else(broken_cache)?;
            ciphers.retain(|c| entry_id(c) != Some(id.as_str()));
        }
        Patch::Folder(folder) => {
            let Some(id) = entry_id(&folder).map(str::to_string) else {
                return Ok(());
            };
            let folders = list_mut(&mut sync, "folders").ok_or_else(broken_cache)?;
            match folders
                .iter()
                .position(|f| entry_id(f) == Some(id.as_str()))
            {
                Some(index) => folders[index] = folder,
                None => folders.push(folder),
            }
        }
        Patch::RemoveFolder(id) => {
            let folders = list_mut(&mut sync, "folders").ok_or_else(broken_cache)?;
            folders.retain(|f| entry_id(f) != Some(id.as_str()));
            // The items in it stay, without a folder — as the server does it.
            let ciphers = list_mut(&mut sync, "ciphers").ok_or_else(broken_cache)?;
            for cipher in ciphers.iter_mut() {
                if entry(cipher, "folderId").and_then(Value::as_str) == Some(id.as_str()) {
                    set_field(cipher, "folderId", Value::Null);
                }
            }
        }
    }
    let text = sync.to_string();
    state
        .storage
        .save_cache(account_id, &text)
        .map_err(|e| Failure::new("io", format!("Couldn't cache the vault: {e}")))?;
    let parsed = parse_sync(&text)?;
    // Opened without the lock: decrypting a big vault takes a while, and
    // everything else waits for the write lock meanwhile.
    let user_key = {
        let guard = state.unlocked.read();
        guard
            .get(account_id)
            .ok_or_else(Failure::locked)?
            .user_key
            .clone()
    };
    let vault = Vault::open(&parsed, &user_key)?;
    let mut guard = state.unlocked.write();
    let unlocked = guard.get_mut(account_id).ok_or_else(Failure::locked)?;
    unlocked.vault = vault;
    Ok(())
}

fn broken_cache() -> Failure {
    Failure::new("io", "The cached vault isn't a sync.")
}

/// The item as it is here, ready to be sent — with the reprompt honoured: an
/// item that asks for the master password can't be changed without it either.
pub(crate) fn prepare(state: &VaultState, account_id: &str, id: &str) -> Result<Item> {
    let guard = state.unlocked.read();
    let unlocked = guard.get(account_id).ok_or_else(Failure::locked)?;
    let item = unlocked
        .vault
        .item(id)
        .ok_or_else(|| Failure::new("not-found", "This item isn't in the vault any more."))?;
    if item.reprompt && !unlocked.reprompt_ok.contains(id) {
        return Err(Failure::new(
            "reprompt",
            "This item asks for the master password first.",
        ));
    }
    Ok(item.clone())
}

pub(crate) fn sealed(
    state: &VaultState,
    account_id: &str,
    item: &Item,
) -> Result<wire::CipherRequest> {
    item.can_save()?;
    let guard = state.unlocked.read();
    let unlocked = guard.get(account_id).ok_or_else(Failure::locked)?;
    let outer = unlocked
        .vault
        .outer_key(item.organization_id.as_deref(), &unlocked.user_key)?;
    Ok(item.seal(outer)?)
}

impl App {
    /// Saves an item: a new one when `id` is empty, otherwise the one it names.
    /// Returns the item's id.
    pub async fn save_item(&self, id: Option<String>, draft: Draft) -> Result<String> {
        let app = self.clone();
        let state = self.vault();
        state.touch();
        let (account_id, account) = state.active_account()?;
        let mut item = match &id {
            Some(id) => {
                let item = prepare(state, &account_id, id)?;
                if item.kind != draft.kind {
                    return Err(Failure::new("invalid", "An item can't change its type."));
                }
                if item.deleted {
                    return Err(Failure::new(
                        "invalid",
                        "An item in the trash can't be changed. Restore it first.",
                    ));
                }
                item
            }
            None => Item::new(draft.kind),
        };
        let collection_ids = item.collection_ids.clone();
        // §25.1: an older canary item, told only by the list, gets its mark on its
        // next save. One whose mark the user took off stays as they left it.
        let unmarked_canary = id
            .as_deref()
            .filter(|_| item.canary_mark().is_none())
            .and_then(|id| crate::extras::canary_of(state, &account_id, id));
        apply_draft(&mut item, draft, &iso_now())?;
        if let Some(canary) = unmarked_canary {
            crate::extras::mark_canary(&mut item, &canary);
        }
        let request = sealed(state, &account_id, &item)?;

        let client = state.client(account.server.clone())?;
        let access = access_token(state, &account_id).await?;
        let answer = match &id {
            Some(id) => client.update_cipher(&access, id, request).await?,
            None => {
                client
                    .create_cipher(&access, request, &collection_ids)
                    .await?
            }
        };
        let saved_id = entry_id(&answer)
            .map(str::to_string)
            .or_else(|| id.clone())
            .unwrap_or_default();
        patch_cache(state, &account_id, Patch::Cipher(answer))?;
        tracing::info!(new = id.is_none(), "item saved");
        app.emit("vault-changed", ());
        emit_status(&app);
        Ok(saved_id)
    }
}

/// Changes one thing about an item that is already there, and saves it.
pub(crate) async fn change_item(
    app: &App,
    state: &VaultState,
    id: &str,
    change: impl FnOnce(&mut Item),
) -> Result<()> {
    try_change_item(app, state, id, |item| {
        change(item);
        Ok(())
    })
    .await
}

/// [`change_item`] with a change that can fail: then nothing is saved.
pub(crate) async fn try_change_item(
    app: &App,
    state: &VaultState,
    id: &str,
    change: impl FnOnce(&mut Item) -> Result<()>,
) -> Result<()> {
    state.touch();
    let (account_id, account) = state.active_account()?;
    let mut item = prepare(state, &account_id, id)?;
    change(&mut item)?;
    let request = sealed(state, &account_id, &item)?;
    let client = state.client(account.server.clone())?;
    let access = access_token(state, &account_id).await?;
    let answer = client.update_cipher(&access, id, request).await?;
    patch_cache(state, &account_id, Patch::Cipher(answer))?;
    app.emit("vault-changed", ());
    emit_status(app);
    Ok(())
}

impl App {
    pub async fn set_favorite(&self, id: String, favorite: bool) -> Result<()> {
        let app = self.clone();
        let state = self.vault();
        change_item(&app, state, &id, |item| item.favorite = favorite).await
    }
}

impl App {
    pub async fn set_item_folder(&self, id: String, folder_id: Option<String>) -> Result<()> {
        let app = self.clone();
        let state = self.vault();
        let folder_id = folder_id.filter(|id| !id.is_empty());
        change_item(&app, state, &id, move |item| item.folder_id = folder_id).await
    }
}

impl App {
    /// Into the trash, or — with `permanent` — gone for good.
    pub async fn delete_item(&self, id: String, permanent: bool) -> Result<()> {
        let app = self.clone();
        let state = self.vault();
        state.touch();
        let (account_id, account) = state.active_account()?;
        prepare(state, &account_id, &id)?;
        let client = state.client(account.server.clone())?;
        let access = access_token(state, &account_id).await?;
        let canary = crate::extras::canary_of(state, &account_id, &id);
        if permanent {
            client.delete_cipher(&access, &id).await?;
            patch_cache(state, &account_id, Patch::RemoveCipher(id))?;
        } else {
            client.trash_cipher(&access, &id).await?;
            patch_cache(state, &account_id, Patch::Trash(id))?;
        }
        // §25.1: a canary goes with its item, to the trash and from it; 404 is fine.
        if let Some(canary) = canary {
            if let Err(error) = client.delete_canary(&access, &canary).await {
                if !matches!(&error, UwuError::Refused { status: 404, .. }) {
                    tracing::warn!(%error, "the canary stayed on the server");
                }
            }
            crate::extras::forget_canary(state, &account_id, &canary);
        }
        tracing::info!(permanent, "item deleted");
        app.emit("vault-changed", ());
        emit_status(&app);
        Ok(())
    }
}

impl App {
    pub async fn restore_item(&self, id: String) -> Result<()> {
        let app = self.clone();
        let state = self.vault();
        state.touch();
        let (account_id, account) = state.active_account()?;
        prepare(state, &account_id, &id)?;
        let client = state.client(account.server.clone())?;
        let access = access_token(state, &account_id).await?;
        let answer = client.restore_cipher(&access, &id).await?;
        if entry_id(&answer).is_some() {
            patch_cache(state, &account_id, Patch::Cipher(answer))?;
        } else {
            sync_account(&app, &account_id).await?;
        }
        app.emit("vault-changed", ());
        emit_status(&app);
        Ok(())
    }
}

impl App {
    /// A new folder when `id` is empty, otherwise a new name for that one.
    pub async fn save_folder(&self, id: Option<String>, name: String) -> Result<String> {
        let app = self.clone();
        let state = self.vault();
        state.touch();
        let (account_id, account) = state.active_account()?;
        let name = name.trim().to_string();
        if name.is_empty() {
            return Err(Failure::new("invalid", "A folder needs a name."));
        }
        let sealed = {
            let guard = state.unlocked.read();
            let unlocked = guard.get(&account_id).ok_or_else(Failure::locked)?;
            EncString::encrypt(name.as_bytes(), &unlocked.user_key).to_string()
        };
        let client = state.client(account.server.clone())?;
        let access = access_token(state, &account_id).await?;
        let answer = match &id {
            Some(id) => client.rename_folder(&access, id, sealed).await?,
            None => client.create_folder(&access, sealed).await?,
        };
        let saved_id = entry_id(&answer)
            .map(str::to_string)
            .or_else(|| id.clone())
            .unwrap_or_default();
        patch_cache(state, &account_id, Patch::Folder(answer))?;
        app.emit("vault-changed", ());
        emit_status(&app);
        Ok(saved_id)
    }
}

impl App {
    /// Removes a folder. The items in it stay, without a folder.
    pub async fn delete_folder(&self, id: String) -> Result<()> {
        let app = self.clone();
        let state = self.vault();
        state.touch();
        let (account_id, account) = state.active_account()?;
        let client = state.client(account.server.clone())?;
        let access = access_token(state, &account_id).await?;
        client.delete_folder(&access, &id).await?;
        patch_cache(state, &account_id, Patch::RemoveFolder(id))?;
        app.emit("vault-changed", ());
        emit_status(&app);
        Ok(())
    }
}

impl VaultState {
    /// A login's address, for opening in the browser.
    pub(crate) fn item_uri(&self, id: &str, index: usize) -> Option<String> {
        let active = self.active.lock().clone()?;
        let unlocked = self.unlocked.read();
        let unlocked = unlocked.get(&active)?;
        let item = unlocked.vault.item(id)?;
        if item.reprompt && !unlocked.reprompt_ok.contains(id) {
            return None;
        }
        let uri = item.login.as_ref()?.uris.get(index)?.uri.to_string();
        // Bitwarden keeps addresses without a scheme too; the browser needs one.
        Some(if uri.contains("://") {
            uri
        } else {
            format!("https://{uri}")
        })
    }

    pub(crate) fn web_vault(&self) -> Option<String> {
        let (_, account) = self.active_account().ok()?;
        Some(account.server.web())
    }
}

/// Idle time from the monotonic clock and the wall clock: a phone asleep in
/// a pocket stops the first, so the longer of the two counts. A wall clock set
/// back by hand reads as zero and leaves the monotonic one.
fn idle_for(monotonic: Duration, wall: Duration) -> Duration {
    monotonic.max(wall)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleeping_counts_towards_the_auto_lock() {
        let s = Duration::from_secs;
        assert_eq!(idle_for(s(30), s(30)), s(30));
        // Two hours asleep: the monotonic clock saw a few seconds of it.
        assert_eq!(idle_for(s(5), s(7200)), s(7200));
        // The wall clock set back: the monotonic one still counts.
        assert_eq!(idle_for(s(600), Duration::ZERO), s(600));
    }

    #[test]
    fn a_wifi_network_is_listed_as_one_with_its_ssid() {
        let field = |name: &str, value: &str, kind: FieldKind| Field {
            name: Some(Zeroizing::new(name.into())),
            value: Some(Zeroizing::new(value.into())),
            kind,
            linked_id: None,
        };
        let mut item = Item::new(ItemKind::Note);
        item.name = Zeroizing::new("Home".into());
        item.fields = vec![
            field("uwulock:type", "wifi", FieldKind::Text),
            field("SSID", "uwu-net", FieldKind::Text),
        ];
        let listed = serde_json::to_value(summary(&item)).unwrap();
        assert_eq!(listed["kind"], "wifi");
        assert_eq!(listed["subtitle"], "uwu-net");

        item.fields[0].value = Some(Zeroizing::new("something else".into()));
        let listed = serde_json::to_value(summary(&item)).unwrap();
        assert_eq!(listed["kind"], "note");
        assert_eq!(listed["subtitle"], Value::Null);
    }

    #[test]
    fn dates_look_like_bitwardens() {
        assert_eq!(iso_from_unix(0, 0), "1970-01-01T00:00:00.000Z");
        // A leap day, and the last second of a year.
        assert_eq!(iso_from_unix(951_782_400, 0), "2000-02-29T00:00:00.000Z");
        assert_eq!(iso_from_unix(1_609_459_199, 7), "2020-12-31T23:59:59.007Z");
        assert_eq!(
            iso_from_unix(1_758_629_400, 250),
            "2025-09-23T12:10:00.250Z"
        );
    }

    #[test]
    fn a_patch_finds_its_list_whatever_the_case() {
        let mut sync = json!({ "Ciphers": [{ "Id": "a" }], "profile": {} });
        let ciphers = list_mut(&mut sync, "ciphers").unwrap();
        assert_eq!(ciphers.len(), 1);
        assert_eq!(entry_id(&ciphers[0]), Some("a"));
        ciphers.push(json!({ "id": "b" }));
        // A sync without folders gets the list it was missing.
        assert!(list_mut(&mut sync, "folders").unwrap().is_empty());
        set_field(&mut sync["Ciphers"][0], "deletedDate", json!("now"));
        assert_eq!(sync["Ciphers"][0]["deletedDate"], json!("now"));
        assert_eq!(sync["Ciphers"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn logout_takes_only_an_account_on_this_device() {
        let dir = std::env::temp_dir().join(format!("uwulock-test-{}", uuid::Uuid::new_v4()));
        let storage = Storage::new(dir.join("data")).unwrap();
        let account = Account {
            version: 1,
            server: Server::self_hosted("vault.example.org").unwrap(),
            email: "nyu@example.org".into(),
            name: None,
            label: None,
            kdf: Kdf::Pbkdf2 {
                iterations: 600_000,
            },
            protected_user_key: "2.x|y|z".into(),
            protected_refresh_token: None,
            protected_remember_token: None,
            last_sync: None,
            hello_user_key: None,
            extras_key_id: None,
            suite_device: None,
        };
        let id = storage.id_for(&account.server, &account.email);
        storage.save_account(&id, &account).unwrap();
        let outside = dir.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let state = VaultState::new(storage);

        let absolute = outside.to_string_lossy().to_string();
        for bad in ["", "..", "nonexistent", absolute.as_str()] {
            let failure = state.log_out(bad).unwrap_err();
            assert_eq!(failure.kind, "logged-out", "{bad:?}");
        }
        assert!(outside.exists());
        assert!(dir.join("data").exists());
        assert_eq!(state.accounts.lock().len(), 1);

        state.log_out(&id).unwrap();
        assert!(state.accounts.lock().is_empty());
        assert_eq!(*state.active.lock(), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_known_account_keeps_its_kdf_strength() {
        let dir = std::env::temp_dir().join(format!("uwulock-test-{}", uuid::Uuid::new_v4()));
        let storage = Storage::new(dir.clone()).unwrap();
        let server = Server::self_hosted("vault.example.org").unwrap();
        let account = Account {
            version: 1,
            server: server.clone(),
            email: "nyu@example.org".into(),
            name: None,
            label: None,
            kdf: Kdf::Pbkdf2 {
                iterations: 600_000,
            },
            protected_user_key: "2.x|y|z".into(),
            protected_refresh_token: None,
            protected_remember_token: None,
            last_sync: None,
            hello_user_key: None,
            extras_key_id: None,
            suite_device: None,
        };
        let id = storage.id_for(&account.server, &account.email);
        storage.save_account(&id, &account).unwrap();
        let state = VaultState::new(storage);
        let pbkdf2 = |iterations| Kdf::Pbkdf2 { iterations };

        let failure = state
            .refuse_weaker_kdf(&server, "nyu@example.org", pbkdf2(5_000))
            .unwrap_err();
        assert_eq!(failure.kind, "weaker-kdf");
        for same_or_stronger in [
            pbkdf2(600_000),
            pbkdf2(2_000_000),
            Kdf::Argon2id {
                iterations: 3,
                memory_mib: 64,
                parallelism: 4,
            },
        ] {
            state
                .refuse_weaker_kdf(&server, "nyu@example.org", same_or_stronger)
                .unwrap();
        }
        // A first login takes Bitwarden's old defaults as they are.
        state
            .refuse_weaker_kdf(&server, "new@example.org", pbkdf2(5_000))
            .unwrap();
        let other = Server::self_hosted("other.example.org").unwrap();
        state
            .refuse_weaker_kdf(&other, "nyu@example.org", pbkdf2(100_000))
            .unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn remembering(dir: &std::path::Path) -> (VaultState, String, Server) {
        let storage = Storage::new(dir.to_path_buf()).unwrap();
        let server = Server::self_hosted("vault.example.org").unwrap();
        let account = Account {
            version: 1,
            server: server.clone(),
            email: "nyu@example.org".into(),
            name: None,
            label: None,
            kdf: Kdf::Pbkdf2 {
                iterations: 600_000,
            },
            protected_user_key: "2.x|y|z".into(),
            protected_refresh_token: None,
            protected_remember_token: None,
            last_sync: None,
            hello_user_key: None,
            extras_key_id: None,
            suite_device: None,
        };
        let id = storage.id_for(&account.server, &account.email);
        storage.save_account(&id, &account).unwrap();
        (VaultState::new(storage), id, server)
    }

    fn open(state: &VaultState, id: &str, key: &SymmetricKey) {
        state.unlocked.write().insert(
            id.to_string(),
            Unlocked::new(key.clone(), Vault::default(), None),
        );
    }

    #[tokio::test]
    async fn an_ended_sso_attempt_never_writes_its_state() {
        let dir = std::env::temp_dir().join(format!("uwulock-test-{}", uuid::Uuid::new_v4()));
        let state = VaultState::new(Storage::new(dir.clone()).unwrap());
        let server = Server::self_hosted("vault.example.org").unwrap();
        let code = |state: &VaultState| PendingSso::Code {
            client: Arc::new(state.client(server.clone()).unwrap()),
            server: server.clone(),
            code: Zeroizing::new("c0de".into()),
            code_verifier: Zeroizing::new("v".repeat(43)),
            redirect_uri: "http://127.0.0.1:4711/sso-callback".into(),
            email_hint: None,
        };

        // Cancelled right after the click, before anything was awaited: the
        // wait ends at once, and the code that comes later doesn't land.
        let attempt = state.sso_begin();
        state.sso_end();
        tokio::time::timeout(Duration::from_secs(1), state.sso_ended(attempt))
            .await
            .unwrap();
        let refused = state.sso_put(attempt, Some(code(&state))).unwrap_err();
        assert_eq!(refused.kind, "cancelled");
        assert!(state.pending_sso.lock().is_none());

        // A new attempt ends the one before.
        let first = state.sso_begin();
        let second = state.sso_begin();
        assert!(!state.sso_current(first));
        assert!(state.sso_put(first, Some(code(&state))).is_err());
        state.sso_put(second, Some(code(&state))).unwrap();
        assert!(state.pending_sso.lock().is_some());

        // A cancel (or a password login, which ends SSO the same way) clears
        // what the current one has, and its later writes are refused.
        state.sso_end();
        assert!(state.pending_sso.lock().is_none());
        assert!(state.sso_put(second, None).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_remembered_device_stays_remembered_until_logout() {
        let dir = std::env::temp_dir().join(format!("uwulock-test-{}", uuid::Uuid::new_v4()));
        let (state, id, server) = remembering(&dir);
        let device = state.storage.device_id();
        let email = "nyu@example.org";
        assert!(state.remembered_token(&server, email).is_none());
        state
            .storage
            .save_remember_token(&id, "remember-1")
            .unwrap();

        // Open, locked, after the server ended the session, after a restart:
        // the token is there every time, with no user key in sight.
        let key = SymmetricKey::generate();
        open(&state, &id, &key);
        assert_eq!(
            state.remembered_token(&server, email).unwrap().as_str(),
            "remember-1"
        );
        state.lock_now();
        assert_eq!(
            state.remembered_token(&server, email).unwrap().as_str(),
            "remember-1"
        );
        open(&state, &id, &key);
        state.session_ended(&id);
        assert!(state.unlocked.read().is_empty());
        assert_eq!(
            state.remembered_token(&server, email).unwrap().as_str(),
            "remember-1"
        );
        let state = VaultState::new(Storage::new(dir.clone()).unwrap());
        assert_eq!(
            state.remembered_token(&server, email).unwrap().as_str(),
            "remember-1"
        );
        // Only for that server and address.
        assert!(state
            .remembered_token(&server, "other@example.org")
            .is_none());
        let other = Server::self_hosted("other.example.org").unwrap();
        assert!(state.remembered_token(&other, email).is_none());

        // The server no longer takes it: gone, the code is asked again.
        state.drop_remember_token(&server, email);
        assert!(state.remembered_token(&server, email).is_none());
        state
            .storage
            .save_remember_token(&id, "remember-2")
            .unwrap();

        // Logging out forgets it; the device stays the same device.
        state.log_out(&id).unwrap();
        assert!(state.storage.load_remember_token(&id).is_none());
        assert!(state.remembered_token(&server, email).is_none());
        assert_eq!(state.storage.device_id(), device);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_sealed_remember_token_moves_out_at_the_next_unlock() {
        let dir = std::env::temp_dir().join(format!("uwulock-test-{}", uuid::Uuid::new_v4()));
        let (state, id, server) = remembering(&dir);
        let email = "nyu@example.org";
        let key = SymmetricKey::generate();
        // As 0.5.0-beta.1 kept it: under the user key, in account.json.
        state.update_account(&id, |account| {
            account.protected_remember_token = Some(Account::seal("old-token", &key));
        });
        // Locked, it doesn't open (that was the bug) …
        assert!(state.remembered_token(&server, email).is_none());
        // … open, it does, even before it moved.
        open(&state, &id, &key);
        assert_eq!(
            state.remembered_token(&server, email).unwrap().as_str(),
            "old-token"
        );

        // Unlocking moves it into its own file, and the sealed copy goes.
        state.adopt_sealed_remember_token(&id, &key);
        assert!(state
            .account(&id)
            .unwrap()
            .protected_remember_token
            .is_none());
        assert!(state
            .storage
            .load_account(&id)
            .unwrap()
            .protected_remember_token
            .is_none());
        state.lock_now();
        assert_eq!(
            state.remembered_token(&server, email).unwrap().as_str(),
            "old-token"
        );

        // A newer token in the file wins over an old sealed one.
        state.storage.save_remember_token(&id, "newer").unwrap();
        state.update_account(&id, |account| {
            account.protected_remember_token = Some(Account::seal("older", &key));
        });
        state.adopt_sealed_remember_token(&id, &key);
        assert_eq!(
            state.remembered_token(&server, email).unwrap().as_str(),
            "newer"
        );
        assert!(state
            .account(&id)
            .unwrap()
            .protected_remember_token
            .is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn hosts_and_card_endings() {
        assert_eq!(
            host_of("https://www.github.com/login").as_deref(),
            Some("github.com")
        );
        assert_eq!(host_of("nas.local:5001").as_deref(), Some("nas.local"));
        assert_eq!(last_four("4111 1111 1111 1234"), "1234");
        assert_eq!(last_four("12"), "12");
    }

    fn secret(text: &str) -> Option<Secret> {
        Some(Zeroizing::new(text.into()))
    }

    fn login_item() -> Item {
        let mut item = Item::new(ItemKind::Login);
        item.name = Zeroizing::new("Mail".into());
        item.notes = secret("note");
        item.revision_date = Some("2026-11-01T00:00:00.000Z".into());
        let login = item.login.as_mut().unwrap();
        login.username = secret("nyu");
        login.password = secret("old");
        login.totp = secret("JBSWY3DP");
        login.uris = vec![LoginUri {
            uri: Zeroizing::new("https://mail.example.com".into()),
            match_kind: None,
            checksum: Some("sum".into()),
        }];
        item.fields = vec![
            Field {
                name: secret("pin"),
                value: secret("1234"),
                kind: FieldKind::Hidden,
                linked_id: None,
            },
            Field {
                name: secret("user"),
                value: None,
                kind: FieldKind::Linked,
                linked_id: Some(100),
            },
        ];
        item
    }

    fn draft(value: Value) -> Draft {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn a_draft_keeps_clears_replaces_and_remaps() {
        let base =
            json!({ "kind": "login", "name": " Mail ", "favorite": false, "reprompt": false });
        let with = |extra: Value| {
            let mut value = base.clone();
            value
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            draft(value)
        };
        let now = "2026-11-08T00:00:00.000Z";

        // `null` keeps, `""` clears, a value replaces.
        let mut item = login_item();
        let login = json!({ "username": null, "password": null, "totp": "", "uris": [] });
        apply_draft(
            &mut item,
            with(json!({ "notes": null, "login": login })),
            now,
        )
        .unwrap();
        assert_eq!(item.name.as_str(), "Mail");
        assert_eq!(item.notes.as_deref().map(|s| s.as_str()), Some("note"));
        let l = item.login.as_ref().unwrap();
        assert_eq!(l.username.as_deref().map(|s| s.as_str()), Some("nyu"));
        assert_eq!(l.password.as_deref().map(|s| s.as_str()), Some("old"));
        assert!(l.totp.is_none());
        assert!(item.password_history.is_empty());

        // A new password goes in, the old one into the history; an address
        // that stayed keeps its checksum, a new one has none.
        let mut item = login_item();
        let login = json!({
            "username": "neko",
            "password": "new",
            "uris": [
                { "uri": "https://mail.example.com", "match": null },
                { "uri": "https://other.example.com", "match": 9 },
            ],
        });
        apply_draft(&mut item, with(json!({ "notes": "", "login": login })), now).unwrap();
        assert!(item.notes.is_none());
        let l = item.login.as_ref().unwrap();
        assert_eq!(l.username.as_deref().map(|s| s.as_str()), Some("neko"));
        assert_eq!(l.password.as_deref().map(|s| s.as_str()), Some("new"));
        assert_eq!(item.password_history.len(), 1);
        assert_eq!(item.password_history[0].password.as_str(), "old");
        assert_eq!(l.uris[0].checksum.as_deref(), Some("sum"));
        assert_eq!(l.uris[1].checksum, None);
        assert_eq!(l.uris[1].match_kind, None);

        // `from` carries the hidden value and the link, by the old index.
        let mut item = login_item();
        let fields = json!([
            { "name": "user", "kind": "linked", "value": null, "from": 1 },
            { "name": "pin", "kind": "hidden", "value": null, "from": 0 },
            { "name": "new", "kind": "hidden", "value": null, "from": null },
        ]);
        apply_draft(&mut item, with(json!({ "fields": fields })), now).unwrap();
        assert_eq!(item.fields[0].linked_id, Some(100));
        assert_eq!(
            item.fields[1].value.as_deref().map(|s| s.as_str()),
            Some("1234")
        );
        assert_eq!(item.fields[1].linked_id, None);
        assert!(item.fields[2].value.is_none());
    }

    #[test]
    fn a_draft_from_an_older_revision_is_a_conflict() {
        let base = json!({ "kind": "login", "name": "Mail", "favorite": false, "reprompt": false });
        let now = "2026-11-08T00:00:00.000Z";
        let mut stale = base.clone();
        stale["revisionDate"] = json!("2026-10-01T00:00:00.000Z");
        let mut item = login_item();
        let failure = apply_draft(&mut item, draft(stale), now).unwrap_err();
        assert_eq!(failure.kind, "conflict");
        assert_eq!(item.name.as_str(), "Mail");

        let mut current = base.clone();
        current["revisionDate"] = json!("2026-11-01T00:00:00.000Z");
        apply_draft(&mut login_item(), draft(current), now).unwrap();
        // Without one (a new item, an older page) nothing is compared.
        apply_draft(&mut login_item(), draft(base), now).unwrap();
    }

    fn cached(text: Value) -> (VaultState, String, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("uwulock-test-{}", uuid::Uuid::new_v4()));
        let (state, id, _) = remembering(&dir);
        state.storage.save_cache(&id, &text.to_string()).unwrap();
        open(&state, &id, &SymmetricKey::generate());
        (state, id, dir)
    }

    fn cache_of(state: &VaultState, id: &str) -> Value {
        serde_json::from_str(&state.storage.load_cache(id).unwrap()).unwrap()
    }

    #[test]
    fn each_patch_lands_in_the_cache_and_the_open_vault() {
        let sync = json!({
            "profile": {},
            "Ciphers": [
                { "Id": "a", "Type": 2, "FolderId": "f" },
                { "Id": "b", "Type": 2 },
            ],
            "Folders": [{ "Id": "f" }],
        });

        let (state, id, dir) = cached(sync.clone());
        patch_cache(&state, &id, Patch::Cipher(json!({ "id": "c", "type": 2 }))).unwrap();
        patch_cache(
            &state,
            &id,
            Patch::Cipher(json!({ "id": "b", "type": 2, "favorite": true })),
        )
        .unwrap();
        let cache = cache_of(&state, &id);
        assert_eq!(cache["Ciphers"].as_array().unwrap().len(), 3);
        assert_eq!(cache["Ciphers"][1]["favorite"], true);
        assert!(state.unlocked.read()[&id].vault.item("c").is_some());

        patch_cache(&state, &id, Patch::Trash("a".into())).unwrap();
        assert!(cache_of(&state, &id)["Ciphers"][0]["deletedDate"].is_string());
        assert!(state.unlocked.read()[&id].vault.item("a").unwrap().deleted);

        patch_cache(&state, &id, Patch::RemoveCipher("a".into())).unwrap();
        assert_eq!(
            cache_of(&state, &id)["Ciphers"].as_array().unwrap().len(),
            2
        );
        assert!(state.unlocked.read()[&id].vault.item("a").is_none());
        std::fs::remove_dir_all(dir).unwrap();

        let (state, id, dir) = cached(sync.clone());
        patch_cache(&state, &id, Patch::Folder(json!({ "id": "g" }))).unwrap();
        assert_eq!(
            cache_of(&state, &id)["Folders"].as_array().unwrap().len(),
            2
        );
        patch_cache(&state, &id, Patch::RemoveFolder("f".into())).unwrap();
        let cache = cache_of(&state, &id);
        assert_eq!(cache["Folders"], json!([{ "id": "g" }]));
        assert_eq!(cache["Ciphers"][0]["FolderId"], Value::Null);
        assert_eq!(
            state.unlocked.read()[&id]
                .vault
                .item("a")
                .unwrap()
                .folder_id,
            None
        );
        std::fs::remove_dir_all(dir).unwrap();

        // Nothing cached: nothing to patch, and no error.
        let dir = std::env::temp_dir().join(format!("uwulock-test-{}", uuid::Uuid::new_v4()));
        let (state, id, _) = remembering(&dir);
        patch_cache(&state, &id, Patch::Trash("a".into())).unwrap();
        assert!(state.storage.load_cache(&id).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
