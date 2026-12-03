//! What the agent offers, from the open vault of the account on screen:
//! Bitwarden's SSH key items and UwUSSH's `key` records (when UwULock
//! Server's suite space is there). Also the names of servers, from UwUSSH's
//! known hosts and hosts. A locked vault has nothing.

use serde_json::Value;
use uwulock_bitwarden::vault::ItemKind;
use uwulock_core::ssh_agent::public_blob;
use uwulock_core::ssh_agent::ssh_key::{HashAlg, PrivateKey, PublicKey};
use zeroize::Zeroizing;

use crate::suite::{identity_of, with_ssh_space};
use crate::vault::VaultState;

/// Where a key is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Source {
    /// A Bitwarden SSH key item.
    Vault,
    /// A key record of UwUSSH's space.
    Uwussh,
}

/// A key the agent can offer.
#[derive(Debug, Clone)]
pub(crate) struct Entry {
    /// `vault:<item id>` or `uwussh:<record id>`.
    pub id: String,
    pub name: String,
    /// `SHA256:…`.
    pub fingerprint: String,
    /// The public key as the wire has it.
    pub blob: Vec<u8>,
    pub source: Source,
    /// The item asks for the master password again.
    pub reprompt: bool,
}

/// The private key's text and its passphrase, while it is being used.
pub(crate) struct Opened {
    pub text: Zeroizing<String>,
    pub passphrase: Option<Zeroizing<String>>,
}

/// The public key that goes with a private key. Taken from the private key
/// itself (OpenSSH keeps it in clear, encrypted or not), so the key offered
/// and shown is the one that signs; the stored public line only when the
/// private key can't be read here.
fn public_of(public: Option<&str>, private: Option<&str>) -> Option<PublicKey> {
    private
        .and_then(|text| PrivateKey::from_openssh(text.trim()).ok())
        .map(|key| key.public_key().clone())
        .or_else(|| PublicKey::from_openssh(public?.trim()).ok())
}

fn entry(
    id: String,
    name: &str,
    public: &PublicKey,
    source: Source,
    reprompt: bool,
) -> Option<Entry> {
    Some(Entry {
        id,
        name: name.trim().to_string(),
        fingerprint: public.fingerprint(HashAlg::Sha256).to_string(),
        blob: public_blob(public).ok()?,
        source,
        reprompt,
    })
}

/// Every key of the open account on screen, the vault's first. The same key
/// twice is offered once.
pub(crate) fn all(state: &VaultState) -> Vec<Entry> {
    let Ok((account_id, _)) = state.active_account() else {
        return Vec::new();
    };
    let mut found: Vec<Entry> = {
        let guard = state.unlocked.read();
        let Some(unlocked) = guard.get(&account_id) else {
            return Vec::new();
        };
        unlocked
            .vault
            .items
            .iter()
            .filter(|item| {
                item.kind == ItemKind::SshKey
                    && !item.deleted
                    && !item.broken
                    && item.archived_date.is_none()
            })
            .filter_map(|item| {
                let ssh = item.ssh_key.as_ref()?;
                let private = ssh
                    .private_key
                    .as_deref()
                    .filter(|k| !k.trim().is_empty())?;
                let public =
                    public_of(ssh.public_key.as_deref().map(String::as_str), Some(private))?;
                entry(
                    format!("vault:{}", item.id),
                    &item.name,
                    &public,
                    Source::Vault,
                    item.reprompt,
                )
            })
            .collect()
    };
    let suite = with_ssh_space(state, &account_id, |space| {
        space
            .live_of("key")
            .filter(|(_, key)| {
                key.get("private_secret_id")
                    .and_then(Value::as_str)
                    .is_some()
            })
            .filter_map(|(id, key)| {
                let private = key
                    .get("private_secret_id")
                    .and_then(Value::as_str)
                    .and_then(|secret| space.secret_text(secret).ok());
                let public = public_of(
                    key.get("public_key").and_then(Value::as_str),
                    private.as_deref().map(String::as_str),
                )?;
                let label = key.get("label").and_then(Value::as_str).unwrap_or("");
                entry(
                    format!("uwussh:{id}"),
                    label,
                    &public,
                    Source::Uwussh,
                    false,
                )
            })
            .collect::<Vec<_>>()
    })
    .unwrap_or_default();
    for key in suite {
        if !found.iter().any(|known| known.blob == key.blob) {
            found.push(key);
        }
    }
    found
}

/// The private key of an entry, from the open vault.
pub(crate) fn private_of(state: &VaultState, id: &str) -> Option<Opened> {
    let (account_id, _) = state.active_account().ok()?;
    if let Some(item_id) = id.strip_prefix("vault:") {
        let guard = state.unlocked.read();
        let item =
            guard.get(&account_id)?.vault.items.iter().find(|item| {
                item.id == item_id && item.kind == ItemKind::SshKey && !item.deleted
            })?;
        let text = item.ssh_key.as_ref()?.private_key.clone()?;
        return Some(Opened {
            text,
            passphrase: None,
        });
    }
    let record_id = id.strip_prefix("uwussh:")?;
    with_ssh_space(state, &account_id, |space| {
        let key = space.record(record_id, "key").ok()?;
        let secret = |field: &str| {
            key.get(field)
                .and_then(Value::as_str)
                .and_then(|id| space.secret_text(id).ok())
        };
        Some(Opened {
            text: secret("private_secret_id")?,
            passphrase: secret("passphrase_secret_id").filter(|p| !p.is_empty()),
        })
    })
    .flatten()
}

/// A server, as UwUSSH knows it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Server {
    /// The host record's name, when one has this address and port.
    pub name: Option<String>,
    pub address: String,
    pub port: u16,
}

/// The server whose host key has `fingerprint` (`SHA256:…`), from UwUSSH's
/// known hosts.
pub(crate) fn server_for(state: &VaultState, fingerprint: &str) -> Option<Server> {
    let (account_id, _) = state.active_account().ok()?;
    with_ssh_space(state, &account_id, |space| {
        let (address, port) = space.live_of("known_host").find_map(|(_, known)| {
            let fp = known.get("fingerprint_sha256").and_then(Value::as_str)?;
            (fp == fingerprint).then(|| {
                (
                    known
                        .get("address")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    port_of(known),
                )
            })
        })?;
        let name = space.live_of("host").find_map(|(_, host)| {
            let same = host.get("address").and_then(Value::as_str) == Some(address.as_str())
                && port_of(host) == port;
            same.then(|| host.get("name").and_then(Value::as_str).map(str::to_string))
                .flatten()
                .filter(|n| !n.trim().is_empty())
        });
        Some(Server {
            name,
            address,
            port,
        })
    })
    .flatten()
}

fn port_of(record: &Value) -> u16 {
    record
        .get("port")
        .and_then(Value::as_u64)
        .and_then(|p| u16::try_from(p).ok())
        .unwrap_or(22)
}

/// A host for the generated ssh config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConfigHost {
    pub name: String,
    pub address: String,
    pub port: u16,
    pub user: Option<String>,
    /// The key's public line, when the host logs in with a key.
    pub public_key: Option<String>,
}

/// UwUSSH's hosts with their login, for `~/.ssh/uwulock/config`. `None`
/// when the space isn't loaded.
pub(crate) fn config_hosts(state: &VaultState) -> Option<Vec<ConfigHost>> {
    let (account_id, _) = state.active_account().ok()?;
    with_ssh_space(state, &account_id, |space| {
        let mut hosts: Vec<(i64, ConfigHost)> = space
            .live_of("host")
            .filter_map(|(_, host)| {
                let address = host.get("address").and_then(Value::as_str)?.trim();
                if address.is_empty() {
                    return None;
                }
                let identity = identity_of(space, host);
                let user = identity
                    .and_then(|i| i.get("username").and_then(Value::as_str))
                    .map(str::trim)
                    .filter(|u| !u.is_empty())
                    .map(str::to_string);
                let public_key = identity
                    .and_then(|i| i.get("key_id").and_then(Value::as_str))
                    .and_then(|id| space.record(id, "key").ok())
                    .and_then(|key| key.get("public_key").and_then(Value::as_str))
                    .filter(|line| PublicKey::from_openssh(line.trim()).is_ok())
                    .map(|line| line.trim().to_string());
                let name = host
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|n| !n.trim().is_empty())
                    .unwrap_or(address)
                    .to_string();
                let position = host.get("position").and_then(Value::as_i64).unwrap_or(0);
                Some((
                    position,
                    ConfigHost {
                        name,
                        address: address.to_string(),
                        port: port_of(host),
                        user,
                        public_key,
                    },
                ))
            })
            .collect();
        hosts.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.name.cmp(&b.1.name)));
        hosts.into_iter().map(|(_, host)| host).collect()
    })
}
