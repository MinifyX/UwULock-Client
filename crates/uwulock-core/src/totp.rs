//! One-time codes (RFC 6238) for logins with an authenticator key, the way
//! Bitwarden reads them: a bare base32 secret, an `otpauth://totp/…` URI with
//! its own digits, period and algorithm, or `steam://<secret>` for Steam Guard.

use hmac::{Hmac, Mac};
use zeroize::Zeroizing;

use crate::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Algorithm {
    Sha1,
    Sha256,
    Sha512,
}

#[derive(Debug)]
pub struct Totp {
    secret: Zeroizing<Vec<u8>>,
    pub digits: u32,
    pub period: u64,
    pub algorithm: Algorithm,
    pub steam: bool,
}

const STEAM_CHARS: &[u8] = b"23456789BCDFGHJKMNPQRTVWXY";

impl Totp {
    pub fn parse(text: &str) -> Result<Totp, Error> {
        let text = text.trim();
        let invalid = || Error::Crypto("the authenticator key isn't valid".into());
        if let Some(secret) = strip_prefix_ci(text, "steam://") {
            return Ok(Totp {
                secret: base32(secret).ok_or_else(invalid)?,
                digits: 5,
                period: 30,
                algorithm: Algorithm::Sha1,
                steam: true,
            });
        }
        if strip_prefix_ci(text, "otpauth://").is_some() {
            let url = url::Url::parse(text).map_err(|_| invalid())?;
            let mut totp = Totp {
                secret: Zeroizing::new(Vec::new()),
                digits: 6,
                period: 30,
                algorithm: Algorithm::Sha1,
                steam: false,
            };
            for (key, value) in url.query_pairs() {
                match key.to_ascii_lowercase().as_str() {
                    "secret" => totp.secret = base32(&value).ok_or_else(invalid)?,
                    "digits" => {
                        totp.digits = value
                            .parse()
                            .ok()
                            .filter(|d| (1..=10).contains(d))
                            .ok_or_else(invalid)?
                    }
                    "period" => {
                        totp.period = value.parse().ok().filter(|p| *p > 0).ok_or_else(invalid)?
                    }
                    "algorithm" => {
                        totp.algorithm = match value.to_ascii_uppercase().as_str() {
                            "SHA1" => Algorithm::Sha1,
                            "SHA256" => Algorithm::Sha256,
                            "SHA512" => Algorithm::Sha512,
                            _ => return Err(invalid()),
                        }
                    }
                    "encoder" if value.eq_ignore_ascii_case("steam") => {
                        totp.steam = true;
                        totp.digits = 5;
                    }
                    _ => {}
                }
            }
            if totp.secret.is_empty() {
                return Err(invalid());
            }
            return Ok(totp);
        }
        Ok(Totp {
            secret: base32(text).ok_or_else(invalid)?,
            digits: 6,
            period: 30,
            algorithm: Algorithm::Sha1,
            steam: false,
        })
    }

    /// The code at `unix_seconds`, and how many seconds it stays valid. The
    /// one to use in a browser build, with the time from `Date.now()`.
    pub fn code_at(&self, unix_seconds: u64) -> (Zeroizing<String>, u64) {
        let counter = unix_seconds / self.period;
        let remaining = self.period - unix_seconds % self.period;
        let hash = match self.algorithm {
            Algorithm::Sha1 => hmac::<Hmac<sha1::Sha1>>(&self.secret, counter),
            Algorithm::Sha256 => hmac::<Hmac<sha2::Sha256>>(&self.secret, counter),
            Algorithm::Sha512 => hmac::<Hmac<sha2::Sha512>>(&self.secret, counter),
        };
        let offset = (hash[hash.len() - 1] & 0x0f) as usize;
        let mut value = u32::from_be_bytes([
            hash[offset] & 0x7f,
            hash[offset + 1],
            hash[offset + 2],
            hash[offset + 3],
        ]);
        let mut code = Zeroizing::new(String::with_capacity(self.digits as usize));
        if self.steam {
            for _ in 0..5 {
                code.push(STEAM_CHARS[(value as usize) % STEAM_CHARS.len()] as char);
                value /= STEAM_CHARS.len() as u32;
            }
        } else {
            let modulus = 10u64.pow(self.digits);
            let number = u64::from(value) % modulus;
            code.push_str(&format!("{number:0width$}", width = self.digits as usize));
        }
        (code, remaining)
    }

    /// The code of the period after the one `unix_seconds` falls in: what the
    /// apps show small below the current code in its last seconds
    /// ([`NEXT_CODE_WINDOW`]).
    pub fn next_code_at(&self, unix_seconds: u64) -> Zeroizing<String> {
        let start_of_next = (unix_seconds / self.period)
            .saturating_add(1)
            .saturating_mul(self.period);
        self.code_at(start_of_next).0
    }

    /// The code a click on the small "next" code means at `unix_seconds`:
    /// the next one while it is shown ([`NEXT_CODE_WINDOW`]); in the first
    /// [`NEXT_CODE_GRACE`] seconds of a period — the row still on screen from
    /// the one before — the current code, which is the one that was shown as
    /// next. `None` at any other time: nothing "next" is on screen then.
    pub fn shown_next_at(&self, unix_seconds: u64) -> Option<Zeroizing<String>> {
        let (current, remaining) = self.code_at(unix_seconds);
        if remaining <= NEXT_CODE_WINDOW {
            Some(self.next_code_at(unix_seconds))
        } else if self.period - remaining < NEXT_CODE_GRACE {
            Some(current)
        } else {
            None
        }
    }

    /// The current code, the next one and how long the current one lasts.
    pub fn codes_at(&self, unix_seconds: u64) -> Codes {
        let (code, remaining) = self.code_at(unix_seconds);
        Codes {
            code,
            next: self.next_code_at(unix_seconds),
            remaining,
            period: self.period,
        }
    }

    /// The code now, by the system clock. Not in a browser build
    /// (`wasm32-unknown-unknown`), where `SystemTime::now` panics: the web
    /// vault passes the time to [`Totp::code_at`] itself (`Date.now() / 1000`).
    #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
    pub fn now(&self) -> (Zeroizing<String>, u64) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        self.code_at(now)
    }
}

/// For how many seconds before a code runs out the apps show the next one
/// too ("Nächster: 123 456"), with its own copy button.
pub const NEXT_CODE_WINDOW: u64 = 10;

/// For how many seconds after a period starts a click on the "next" code of
/// the period before still counts ([`Totp::shown_next_at`]).
pub const NEXT_CODE_GRACE: u64 = 2;

/// The codes at one moment: [`Totp::codes_at`].
#[derive(Debug, serde::Serialize)]
pub struct Codes {
    #[serde(serialize_with = "plain")]
    pub code: Zeroizing<String>,
    /// The code of the following period.
    #[serde(serialize_with = "plain")]
    pub next: Zeroizing<String>,
    /// Seconds the current code stays valid, 1 ..= `period`.
    pub remaining: u64,
    pub period: u64,
}

impl Codes {
    /// Whether the next code is worth showing: the last
    /// [`NEXT_CODE_WINDOW`] seconds of the period.
    pub fn show_next(&self) -> bool {
        self.remaining <= NEXT_CODE_WINDOW
    }
}

pub(crate) fn plain<S: serde::Serializer>(
    value: &Zeroizing<String>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(value)
}

fn hmac<M: Mac + hmac::digest::KeyInit>(key: &[u8], counter: u64) -> Vec<u8> {
    let mut mac = <M as Mac>::new_from_slice(key).expect("any key length");
    mac.update(&counter.to_be_bytes());
    mac.finalize().into_bytes().to_vec()
}

/// `text` without `prefix`, ignoring ASCII case. `get` rather than indexing:
/// the prefix length can fall inside a multi-byte character of whatever a
/// shared item holds, and slicing there would panic.
fn strip_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.get(..prefix.len())
        .filter(|start| start.eq_ignore_ascii_case(prefix))
        .map(|_| &text[prefix.len()..])
}

/// RFC 4648 base32, forgiving like authenticator apps: spaces, dashes, lower
/// case and missing padding are fine.
fn base32(text: &str) -> Option<Zeroizing<Vec<u8>>> {
    let mut out = Zeroizing::new(Vec::with_capacity(text.len() * 5 / 8));
    let (mut buffer, mut bits) = (0u64, 0u32);
    for c in text.chars() {
        let value = match c.to_ascii_uppercase() {
            c @ 'A'..='Z' => c as u64 - 'A' as u64,
            c @ '2'..='7' => c as u64 - '2' as u64 + 26,
            ' ' | '-' | '=' => continue,
            _ => return None,
        };
        buffer = (buffer << 5) | value;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    // "A" is five bits: no whole byte, so no key.
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    // RFC 6238, appendix B: the ASCII secret "12345678901234567890", 8 digits.
    const RFC_SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";

    #[test]
    fn rfc_6238_sha1() {
        let totp = Totp::parse(&format!("otpauth://totp/x?secret={RFC_SECRET}&digits=8")).unwrap();
        assert_eq!(totp.code_at(59).0.as_str(), "94287082");
        assert_eq!(totp.code_at(1_111_111_109).0.as_str(), "07081804");
        assert_eq!(totp.code_at(20_000_000_000).0.as_str(), "65353130");
        assert_eq!(totp.code_at(59).1, 1);
    }

    #[test]
    fn rfc_6238_sha256() {
        // The SHA-256 secret is "12345678901234567890123456789012".
        let secret = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZA";
        let totp = Totp::parse(&format!(
            "otpauth://totp/x?secret={secret}&digits=8&algorithm=SHA256"
        ))
        .unwrap();
        assert_eq!(totp.code_at(59).0.as_str(), "46119246");
    }

    #[test]
    fn bare_secrets_are_forgiving() {
        let a = Totp::parse("gezd gnbv gy3t qojq gezd gnbv gy3t qojq").unwrap();
        let b = Totp::parse(RFC_SECRET).unwrap();
        assert_eq!(a.code_at(59).0, b.code_at(59).0);
        assert_eq!(a.code_at(59).0.len(), 6);
        assert!(Totp::parse("not base32!").is_err());
        assert!(Totp::parse("").is_err());
    }

    #[test]
    fn non_ascii_keys_are_refused_not_a_panic() {
        for text in [
            "0000000é",
            "otpauth:/éé",
            "steam:/é",
            "otpauth://é",
            "ééééé",
            "stéam://x",
        ] {
            assert!(Totp::parse(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn parse_never_panics_on_multi_byte_text() {
        // A multi-byte character at every offset up to and past both prefix
        // lengths, behind every start of either scheme.
        for scheme in ["", "steam://", "otpauth://", "STEAM://", "OtpAuth://"] {
            for cut in 0..=scheme.len() {
                for c in ['é', '€', '𝄞', '\u{0}', '/'] {
                    for pad in 0..12 {
                        let zeros = "0".repeat(pad);
                        let _ = Totp::parse(&format!("{}{zeros}{c}", &scheme[..cut]));
                        let _ = Totp::parse(&format!("{}{c}{zeros}{c}", &scheme[..cut]));
                    }
                }
            }
        }
    }

    #[test]
    fn the_next_code_is_the_one_of_the_following_period() {
        let totp = Totp::parse(&format!("otpauth://totp/x?secret={RFC_SECRET}&digits=8")).unwrap();
        // 59 is the last second of period 1; 60 starts period 2.
        assert_eq!(totp.next_code_at(59), totp.code_at(60).0);
        assert_eq!(totp.next_code_at(31), totp.code_at(60).0);
        assert_ne!(totp.next_code_at(30), totp.code_at(30).0);
        let codes = totp.codes_at(59);
        assert_eq!(codes.code.as_str(), "94287082");
        assert_eq!(codes.next, totp.code_at(60).0);
        assert_eq!((codes.remaining, codes.period), (1, 30));
        assert!(codes.show_next());
        assert!(!totp.codes_at(30).show_next());
        assert!(totp.codes_at(50).show_next());
        assert!(!totp.codes_at(49).show_next());
        let json = serde_json::to_value(&codes).unwrap();
        assert_eq!(json["code"], "94287082");
        assert_eq!(json["remaining"], 1);
        // A period of 90 seconds, and the end of time, stay sane.
        let slow = Totp::parse(&format!("otpauth://totp/x?secret={RFC_SECRET}&period=90")).unwrap();
        assert_eq!(slow.next_code_at(100), slow.code_at(180).0);
        let _ = totp.next_code_at(u64::MAX);
    }

    #[test]
    fn a_secret_without_a_whole_byte_is_none() {
        assert!(Totp::parse("A").is_err());
        assert!(Totp::parse("otpauth://totp/x?secret=A").is_err());
        assert!(Totp::parse("AA").is_ok());
    }

    #[test]
    fn steam_codes() {
        let totp = Totp::parse(&format!("steam://{RFC_SECRET}")).unwrap();
        let (code, _) = totp.code_at(59);
        assert_eq!(code.len(), 5);
        assert!(code.bytes().all(|c| STEAM_CHARS.contains(&c)));
    }

    #[test]
    fn a_click_on_next_copies_what_was_shown() {
        let totp = Totp::parse("JBSWY3DPEHPK3PXP").unwrap();
        // Last ten seconds: the next code.
        assert_eq!(
            totp.shown_next_at(25).unwrap().as_str(),
            totp.code_at(30).0.as_str()
        );
        // Just after the change: the code that was shown as next, now current.
        assert_eq!(
            totp.shown_next_at(31).unwrap().as_str(),
            totp.code_at(30).0.as_str()
        );
        // In between nothing next is on screen.
        assert!(totp.shown_next_at(35).is_none());
        // No overflow at the end of time.
        let one = Totp::parse("otpauth://totp/x?secret=JBSWY3DPEHPK3PXP&period=1").unwrap();
        let _ = one.next_code_at(u64::MAX);
    }
}
