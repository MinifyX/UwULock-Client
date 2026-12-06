//! Unlocking with an immurok on Linux: the fingerprint key over Bluetooth,
//! through the immurok daemon's socket.
//!
//! The device keeps up to 50 "API" values in its own storage and hands one
//! out only after a finger on its sensor (the firmware gates the read, not
//! the daemon). UwULock keeps 32 random bytes there per account, as hex, and
//! they seal the copy of the user key the way a phone's Keystore secret
//! does (uwulock-app's hello.rs, `k1:`). Nothing of it is on this disk.
//!
//! The daemon speaks one text line per connection on
//! `/run/immurok/pam.sock` (immurok/app-linux-rs, `socket.rs`):
//! `STATUS`, `KEY:CACHE:names`, `KEY:API_IMPORT:<hex>`, `KEY:DELETE:api:<n>`
//! and `GET:api:<name>`. It lets only the user of the active session ask for
//! keys.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use rand::RngCore as _;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

const SOCKET: &str = "/run/immurok/pam.sock";
/// An API entry's name on the device: 32 bytes with the closing zero.
const NAME_LEN: usize = 32;
/// Long enough for the person to find the device and put a finger on it.
const TOUCH: Duration = Duration::from_secs(60);
const QUICK: Duration = Duration::from_secs(3);

/// Why the device gave nothing.
#[derive(Debug)]
pub enum Refusal {
    /// The finger didn't come, or didn't match.
    Cancelled(String),
    /// The device doesn't know the account's entry (any more).
    Missing,
    /// Anything else: no daemon, no device, a full device, …
    Failed(String),
}

fn ask(line: &str, wait: Duration) -> Result<String, Refusal> {
    let failed = |e: std::io::Error| Refusal::Failed(format!("The immurok daemon: {e}"));
    let stream = UnixStream::connect(SOCKET)
        .map_err(|e| Refusal::Failed(format!("The immurok daemon isn't reachable ({e}).")))?;
    stream.set_read_timeout(Some(wait)).map_err(failed)?;
    stream.set_write_timeout(Some(QUICK)).map_err(failed)?;
    (&stream)
        .write_all(format!("{line}\n").as_bytes())
        .map_err(failed)?;
    let mut answer = String::new();
    BufReader::new(&stream)
        .read_line(&mut answer)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {
                Refusal::Cancelled("No finger on the immurok in time.".into())
            }
            _ => failed(e),
        })?;
    Ok(answer.trim_end_matches(['\r', '\n']).to_string())
}

/// A paired immurok is connected right now.
pub fn available() -> bool {
    // STATUS:connected:name:battery:version:unpaired:link_up
    let Ok(status) = ask("STATUS", QUICK) else {
        return false;
    };
    let fields: Vec<&str> = status.split(':').collect();
    fields.first() == Some(&"STATUS")
        && fields.get(1) == Some(&"1")
        && fields.get(5).is_none_or(|unpaired| *unpaired == "0")
}

/// The entry's name on the device. The account's own name is too long for
/// it, so a hash of it, still recognisable in immurok's key list.
fn entry_name(name: &str) -> String {
    let digest = hex(&Sha256::digest(name.as_bytes()));
    format!("uwulock-{}", &digest[..NAME_LEN - 1 - "uwulock-".len()])
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

#[derive(Deserialize)]
struct Entry {
    index: u8,
    category: String,
    name: String,
}

/// Where the device keeps the entry, from the daemon's list (no finger).
fn index_of(entry: &str) -> Option<u8> {
    let answer = ask("KEY:CACHE:names", QUICK).ok()?;
    let entries: Vec<Entry> = serde_json::from_str(answer.strip_prefix("OK:")?).ok()?;
    entries
        .into_iter()
        .find(|e| e.category == "api" && e.name == entry)
        .map(|e| e.index)
}

fn refusal(answer: &str) -> Refusal {
    if answer.starts_with("DENY") || answer.contains("TIMEOUT") || answer.contains("REJECT") {
        Refusal::Cancelled("The immurok said no.".into())
    } else if answer.contains("NOT_FOUND") {
        Refusal::Missing
    } else {
        Refusal::Failed(format!("The immurok said: {answer}"))
    }
}

/// The account's 32 bytes, after a finger. `create`: new ones first,
/// replacing the account's old entry.
pub fn secret(name: &str, create: bool) -> Result<Zeroizing<[u8; 32]>, Refusal> {
    let entry = entry_name(name);
    if create {
        // An old entry first, so `GET` can't find that one instead. The
        // finger for it also lets the import through (the device's
        // cooldown).
        if let Some(index) = index_of(&entry) {
            let answer = ask(&format!("KEY:DELETE:api:{index}"), TOUCH)?;
            if !answer.starts_with("OK") {
                return Err(refusal(&answer));
            }
        }
        let mut secret = Zeroizing::new([0u8; 32]);
        rand::rngs::OsRng.fill_bytes(secret.as_mut());
        let mut payload = Zeroizing::new(vec![0u8; NAME_LEN]);
        payload[..entry.len()].copy_from_slice(entry.as_bytes());
        payload.extend_from_slice(hex(secret.as_ref()).as_bytes());
        let line = Zeroizing::new(format!("KEY:API_IMPORT:{}", hex(&payload)));
        let answer = ask(&line, TOUCH)?;
        if !answer.starts_with("OK") {
            return Err(refusal(&answer));
        }
        return Ok(secret);
    }
    let answer = Zeroizing::new(ask(&format!("GET:api:{entry}"), TOUCH)?);
    let Some(value) = answer.strip_prefix("OK:") else {
        return Err(refusal(&answer));
    };
    let bytes = Zeroizing::new(unhex(value).ok_or(Refusal::Missing)?);
    let secret: [u8; 32] = bytes.as_slice().try_into().map_err(|_| Refusal::Missing)?;
    Ok(Zeroizing::new(secret))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_names_fit_the_device() {
        let name = entry_name("UwULock-0f8fad5b-d9cb-469f-a165-70867728950e");
        assert_eq!(name.len(), NAME_LEN - 1);
        assert!(name.starts_with("uwulock-"));
        assert_ne!(name, entry_name("UwULock-other"));
    }

    #[test]
    fn hex_goes_both_ways() {
        let bytes = [0u8, 1, 0xab, 0xff];
        assert_eq!(unhex(&hex(&bytes)).unwrap(), bytes);
        assert!(unhex("abc").is_none());
        assert!(unhex("zz").is_none());
    }

    #[test]
    fn answers_become_refusals() {
        assert!(matches!(
            refusal("DENY:NOT_AUTHORIZED"),
            Refusal::Cancelled(_)
        ));
        assert!(matches!(refusal("ERROR:NOT_FOUND:x"), Refusal::Missing));
        assert!(matches!(refusal("ERROR:BUSY"), Refusal::Failed(_)));
    }

    /// With a paired immurok at hand: `cargo test --lib immurok -- --ignored
    /// --nocapture`, and a finger on it when asked. Leaves one entry
    /// (`uwulock-…` of "UwULock-hardware-test") on the device.
    #[test]
    #[ignore]
    fn on_a_real_device() {
        assert!(available(), "no paired immurok connected");
        let name = "UwULock-hardware-test";
        eprintln!("finger on the immurok (save, maybe twice) …");
        let made = secret(name, true).unwrap_or_else(|e| panic!("create: {e:?}"));
        eprintln!("finger on the immurok (read) …");
        let read = secret(name, false).unwrap_or_else(|e| panic!("open: {e:?}"));
        assert_eq!(*made, *read);
        eprintln!("finger on the immurok (replace) …");
        let again = secret(name, true).unwrap_or_else(|e| panic!("replace: {e:?}"));
        assert_ne!(*again, *made);
        let read = secret(name, false).unwrap_or_else(|e| panic!("open again: {e:?}"));
        assert_eq!(*again, *read);
        assert!(matches!(
            secret("UwULock-never-made", false),
            Err(Refusal::Missing)
        ));
    }
}
