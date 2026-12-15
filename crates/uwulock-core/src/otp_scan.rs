//! What a scanned QR code means for two-step login: one `otpauth://totp/…`
//! key, or Google Authenticator's export (`otpauth-migration://offline?data=…`)
//! with several. Each comes out as a login's authenticator key ([`Totp`]
//! reads it) with the issuer and account it was made for.
//!
//! The text comes from a camera or a picture: anything at all. Lengths are
//! bounded, nothing panics, and a key [`Totp`] can't use (HOTP, MD5, a broken
//! secret) is counted in [`Scan::skipped`] rather than refused as a whole.

use base64::Engine as _;
use serde::Serialize;
use zeroize::Zeroizing;

use crate::totp::{plain, Totp};

/// More than a QR code holds (2953 bytes at most): anything longer is not one.
const MAX_TEXT: usize = 16 * 1024;

/// What one scan found.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Scan {
    pub accounts: Vec<ScannedAccount>,
    /// Keys that were there but can't be used: HOTP (counter-based codes),
    /// an algorithm or length one-time codes here don't have, a broken secret.
    pub skipped: usize,
}

/// One key, ready to save as a login. No `Debug`: `totp` is the secret.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScannedAccount {
    /// Who made the key ("GitHub"); empty if the code doesn't say.
    pub issuer: String,
    /// Whose it is, usually a user name or email address; may be empty.
    pub account: String,
    /// The authenticator key as a login stores it: an `otpauth://totp/…` URI.
    #[serde(serialize_with = "plain")]
    pub totp: Zeroizing<String>,
}

/// `text` as two-step keys; `None` if it isn't a QR code for them at all
/// (a web address, a Wi-Fi code, an export too damaged to read).
pub fn read(text: &str) -> Option<Scan> {
    let text = text.trim();
    if text.len() > MAX_TEXT {
        return None;
    }
    let scheme = text.get(..text.find(':')?)?;
    if scheme.eq_ignore_ascii_case("otpauth") {
        let mut scan = Scan {
            accounts: Vec::new(),
            skipped: 0,
        };
        match read_uri(text) {
            Some(account) => scan.accounts.push(account),
            None => scan.skipped = 1,
        }
        Some(scan)
    } else if scheme.eq_ignore_ascii_case("otpauth-migration") {
        read_migration(text)
    } else {
        None
    }
}

/// One `otpauth://` key, kept as it came (with its own period, digits,
/// algorithm); `None` unless it is a TOTP key [`Totp`] reads.
fn read_uri(text: &str) -> Option<ScannedAccount> {
    let url = url::Url::parse(text).ok()?;
    if !url.host_str()?.eq_ignore_ascii_case("totp") {
        return None;
    }
    Totp::parse(text).ok()?;
    let issuer = url
        .query_pairs()
        .find(|(key, _)| key.eq_ignore_ascii_case("issuer"))
        .map(|(_, value)| value.into_owned());
    let label = percent_decode(url.path().trim_start_matches('/'));
    let (issuer, account) = split_label(&label, issuer.as_deref().unwrap_or(""));
    Some(ScannedAccount {
        issuer,
        account,
        totp: Zeroizing::new(text.to_string()),
    })
}

/// Google Authenticator's export: a base64 protobuf `MigrationPayload` whose
/// field 1 repeats `OtpParameters`.
fn read_migration(text: &str) -> Option<Scan> {
    let url = url::Url::parse(text).ok()?;
    let data = url
        .query_pairs()
        .find(|(key, _)| key == "data")
        .map(|(_, value)| Zeroizing::new(value.into_owned()))?;
    // A `+` the code left unescaped reads as a space in a query.
    let data = Zeroizing::new(data.replace(' ', "+"));
    let engine = base64::engine::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::GeneralPurposeConfig::new()
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent),
    );
    let payload = Zeroizing::new(engine.decode(data.as_bytes()).ok()?);
    let mut scan = Scan {
        accounts: Vec::new(),
        skipped: 0,
    };
    for (field, value) in fields(&payload)? {
        if let (1, Value::Bytes(parameters)) = (field, value) {
            match read_parameters(parameters) {
                Some(account) => scan.accounts.push(account),
                None => scan.skipped += 1,
            }
        }
    }
    Some(scan)
}

/// One `OtpParameters`: secret (1), name (2), issuer (3), algorithm (4:
/// SHA1, SHA256, SHA512, MD5), digits (5: six, eight), type (6: HOTP, TOTP).
/// 0 is "unspecified" in each enum and means the usual.
fn read_parameters(data: &[u8]) -> Option<ScannedAccount> {
    let (mut secret, mut name, mut issuer) = (&[][..], String::new(), String::new());
    let (mut algorithm, mut digits) = ("SHA1", 6);
    for (field, value) in fields(data)? {
        match (field, value) {
            (1, Value::Bytes(bytes)) => secret = bytes,
            (2, Value::Bytes(bytes)) => name = String::from_utf8_lossy(bytes).into_owned(),
            (3, Value::Bytes(bytes)) => issuer = String::from_utf8_lossy(bytes).into_owned(),
            (4, Value::Int(n)) => {
                algorithm = match n {
                    0 | 1 => "SHA1",
                    2 => "SHA256",
                    3 => "SHA512",
                    _ => return None,
                }
            }
            (5, Value::Int(n)) => {
                digits = match n {
                    0 | 1 => 6,
                    2 => 8,
                    _ => return None,
                }
            }
            (6, Value::Int(n)) if n != 0 && n != 2 => return None,
            _ => {}
        }
    }
    if secret.is_empty() {
        return None;
    }
    let (issuer, account) = split_label(&name, &issuer);
    let label = if issuer.is_empty() {
        percent_encode(&account)
    } else {
        format!("{}:{}", percent_encode(&issuer), percent_encode(&account))
    };
    // Room for all of it up front: growing would leave a copy of the secret behind.
    // Fixed parts ≤ 67 bytes, the issuer parameter ≤ the label, base32 ≤ 1.6 × secret + 8.
    let mut totp = Zeroizing::new(String::with_capacity(
        96 + 2 * label.len() + secret.len() * 2,
    ));
    totp.push_str("otpauth://totp/");
    totp.push_str(&label);
    totp.push_str("?secret=");
    totp.push_str(&base32(secret));
    if !issuer.is_empty() {
        totp.push_str("&issuer=");
        totp.push_str(&percent_encode(&issuer));
    }
    totp.push_str(&format!("&algorithm={algorithm}&digits={digits}&period=30"));
    Totp::parse(&totp).ok()?;
    Some(ScannedAccount {
        issuer,
        account,
        totp,
    })
}

/// A label "Issuer:account" (or "Issuer: account") and the issuer parameter,
/// as issuer and account. The parameter wins; a label without a colon is
/// only the account.
fn split_label(label: &str, issuer: &str) -> (String, String) {
    let (prefix, account) = match label.split_once(':') {
        Some((prefix, account)) => (prefix.trim(), account.trim()),
        None => ("", label.trim()),
    };
    let issuer = if issuer.trim().is_empty() {
        prefix
    } else {
        issuer.trim()
    };
    (issuer.to_string(), account.to_string())
}

enum Value<'a> {
    Int(u64),
    Bytes(&'a [u8]),
}

/// The fields of one protobuf message, in order; `None` if it is cut off or
/// uses a wire type an export never has (groups).
fn fields(mut data: &[u8]) -> Option<Vec<(u64, Value<'_>)>> {
    let mut out = Vec::new();
    while !data.is_empty() {
        let key = varint(&mut data)?;
        let value = match key & 7 {
            0 => Value::Int(varint(&mut data)?),
            1 => Value::Int(u64::from_le_bytes(take(&mut data, 8)?.try_into().ok()?)),
            2 => {
                let len = usize::try_from(varint(&mut data)?).ok()?;
                Value::Bytes(take(&mut data, len)?)
            }
            5 => Value::Int(u64::from(u32::from_le_bytes(
                take(&mut data, 4)?.try_into().ok()?,
            ))),
            _ => return None,
        };
        out.push((key >> 3, value));
    }
    Some(out)
}

fn varint(data: &mut &[u8]) -> Option<u64> {
    let mut value = 0u64;
    for shift in 0..10 {
        let (&byte, rest) = data.split_first()?;
        *data = rest;
        value |= u64::from(byte & 0x7f) << (7 * shift);
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

fn take<'a>(data: &mut &'a [u8], len: usize) -> Option<&'a [u8]> {
    if len > data.len() {
        return None;
    }
    let (head, rest) = data.split_at(len);
    *data = rest;
    Some(head)
}

/// RFC 4648 base32 without padding, how authenticator keys are written.
fn base32(bytes: &[u8]) -> Zeroizing<String> {
    const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut out = Zeroizing::new(String::with_capacity(bytes.len().div_ceil(5) * 8));
    let (mut buffer, mut bits) = (0u32, 0u32);
    for &byte in bytes {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((buffer >> bits) & 31) as usize] as char);
        }
        buffer &= (1 << bits) - 1;
    }
    if bits > 0 {
        out.push(ALPHABET[((buffer << (5 - bits)) & 31) as usize] as char);
    }
    out
}

/// Everything but RFC 3986's unreserved characters as `%XX`.
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `%XX` back to bytes; a `%` without two hex digits stays as it is.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .filter(|h| h.iter().all(u8::is_ascii_hexdigit))
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (byte, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    // RFC 6238's SHA-1 secret, "12345678901234567890".
    const RFC_SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";

    fn varint_bytes(mut n: u64, out: &mut Vec<u8>) {
        loop {
            let byte = (n & 0x7f) as u8;
            n >>= 7;
            if n == 0 {
                out.push(byte);
                return;
            }
            out.push(byte | 0x80);
        }
    }

    fn bytes_field(field: u64, value: &[u8], out: &mut Vec<u8>) {
        varint_bytes(field << 3 | 2, out);
        varint_bytes(value.len() as u64, out);
        out.extend_from_slice(value);
    }

    fn int_field(field: u64, value: u64, out: &mut Vec<u8>) {
        varint_bytes(field << 3, out);
        varint_bytes(value, out);
    }

    /// One `OtpParameters`: secret, name, issuer, algorithm, digits, type.
    fn parameters(secret: &[u8], name: &str, issuer: &str, enums: [u64; 3]) -> Vec<u8> {
        let mut out = Vec::new();
        bytes_field(1, secret, &mut out);
        bytes_field(2, name.as_bytes(), &mut out);
        bytes_field(3, issuer.as_bytes(), &mut out);
        int_field(4, enums[0], &mut out);
        int_field(5, enums[1], &mut out);
        int_field(6, enums[2], &mut out);
        int_field(7, 0, &mut out);
        out
    }

    fn migration(entries: &[Vec<u8>]) -> String {
        let mut payload = Vec::new();
        for entry in entries {
            bytes_field(1, entry, &mut payload);
        }
        int_field(2, 1, &mut payload);
        int_field(3, 1, &mut payload);
        let data = base64::engine::general_purpose::STANDARD.encode(&payload);
        // As the export writes it: the base64 percent-encoded.
        let data = data
            .replace('+', "%2B")
            .replace('/', "%2F")
            .replace('=', "%3D");
        format!("otpauth-migration://offline?data={data}")
    }

    #[test]
    fn one_totp_uri() {
        let text = format!(
            "otpauth://totp/Example%20Co:alice@example.com?secret={RFC_SECRET}&issuer=Example%20Co"
        );
        let scan = read(&text).unwrap();
        assert_eq!(scan.skipped, 0);
        let [account] = &scan.accounts[..] else {
            panic!("one account")
        };
        assert_eq!(account.issuer, "Example Co");
        assert_eq!(account.account, "alice@example.com");
        assert_eq!(account.totp.as_str(), text);
    }

    #[test]
    fn issuer_from_the_label_or_the_parameter() {
        let scan = read(&format!("otpauth://totp/Shop:bob?secret={RFC_SECRET}")).unwrap();
        assert_eq!(
            (
                scan.accounts[0].issuer.as_str(),
                scan.accounts[0].account.as_str()
            ),
            ("Shop", "bob")
        );
        let scan = read(&format!(
            "OTPAUTH://TOTP/bob@example.org?secret={RFC_SECRET}&issuer=Forum"
        ))
        .unwrap();
        assert_eq!(
            (
                scan.accounts[0].issuer.as_str(),
                scan.accounts[0].account.as_str()
            ),
            ("Forum", "bob@example.org")
        );
        let scan = read(&format!("otpauth://totp/?secret={RFC_SECRET}")).unwrap();
        assert_eq!(scan.accounts[0].issuer, "");
        assert_eq!(scan.accounts[0].account, "");
    }

    #[test]
    fn hotp_and_broken_keys_are_skipped() {
        let hotp = read(&format!("otpauth://hotp/x?secret={RFC_SECRET}&counter=1")).unwrap();
        assert_eq!((hotp.accounts.len(), hotp.skipped), (0, 1));
        let broken = read("otpauth://totp/x?secret=not-base32!").unwrap();
        assert_eq!((broken.accounts.len(), broken.skipped), (0, 1));
        let md5 = read(&format!(
            "otpauth://totp/x?secret={RFC_SECRET}&algorithm=MD5"
        ))
        .unwrap();
        assert_eq!(md5.skipped, 1);
    }

    #[test]
    fn other_codes_are_none() {
        for text in [
            "https://example.com/",
            "WIFI:S:example;T:WPA;P:x;;",
            "",
            "otpauth",
            "plain text",
            "é:x",
        ] {
            assert!(read(text).is_none(), "{text:?}");
        }
        let long = format!("otpauth://totp/x?secret={}", "A".repeat(MAX_TEXT));
        assert!(read(&long).is_none());
    }

    #[test]
    fn a_google_authenticator_export() {
        let text = migration(&[
            parameters(
                b"12345678901234567890",
                "alice@example.com",
                "Example",
                [1, 1, 2],
            ),
            parameters(
                b"12345678901234567890123456789012",
                "Shop: bob",
                "",
                [2, 2, 2],
            ),
            parameters(b"12345678901234567890", "counter", "Bank", [1, 1, 1]),
            parameters(b"12345678901234567890", "old", "Legacy", [4, 1, 2]),
            parameters(b"", "empty", "Nothing", [1, 1, 2]),
        ]);
        let scan = read(&text).unwrap();
        assert_eq!(scan.skipped, 3);
        let [first, second] = &scan.accounts[..] else {
            panic!("two accounts")
        };
        assert_eq!(
            (first.issuer.as_str(), first.account.as_str()),
            ("Example", "alice@example.com")
        );
        assert_eq!(
            (second.issuer.as_str(), second.account.as_str()),
            ("Shop", "bob")
        );
        // The same codes as RFC 6238's own vectors: secret, algorithm and
        // digits came through.
        let totp = Totp::parse(&first.totp).unwrap();
        assert_eq!(totp.code_at(59).0.len(), 6);
        assert_eq!(
            Totp::parse(&format!("otpauth://totp/x?secret={RFC_SECRET}&digits=6"))
                .unwrap()
                .code_at(59)
                .0,
            totp.code_at(59).0
        );
        let totp = Totp::parse(&second.totp).unwrap();
        assert_eq!(totp.code_at(59).0.as_str(), "46119246");
        // Read back by the URI reader: the same issuer and account.
        let again = read(&second.totp).unwrap();
        assert_eq!(again.accounts[0].issuer, "Shop");
        assert_eq!(again.accounts[0].account, "bob");
    }

    #[test]
    fn the_key_is_built_without_growing() {
        // A long issuer full of characters that percent-encode to three bytes each.
        let issuer = "é ".repeat(100);
        let text = migration(&[parameters(b"12345678901234567890", "a", &issuer, [1, 1, 2])]);
        let scan = read(&text).unwrap();
        let totp = &scan.accounts[0].totp;
        let label = format!("{}:a", percent_encode(issuer.trim()));
        // Still the capacity it started with: no reallocation left a copy of the secret.
        assert_eq!(totp.capacity(), 96 + 2 * label.len() + 20 * 2);
        assert!(totp.len() <= totp.capacity());
    }

    #[test]
    fn an_unescaped_plus_in_the_export_still_reads() {
        // 0xfb 0xff... base64-encodes with `+` and `/`.
        let text = migration(&[parameters(&[0xfb; 20], "x", "y", [1, 1, 2])]);
        let raw = text.replace("%2B", "+").replace("%2F", "/");
        assert_eq!(read(&raw).unwrap().accounts.len(), 1);
    }

    #[test]
    fn broken_exports_are_none_not_a_panic() {
        for data in ["", "%%%", "AAAA", "////", "gA", "CgA", "Cv8B", "Cg=="] {
            let _ = read(&format!("otpauth-migration://offline?data={data}"));
        }
        assert!(read("otpauth-migration://offline").is_none());
        // A length past the end, a varint without an end, a group.
        for payload in [&[0x0a, 0x05, 0x01][..], &[0x08, 0xff, 0xff], &[0x0b]] {
            let data = base64::engine::general_purpose::STANDARD.encode(payload);
            assert!(read(&format!("otpauth-migration://offline?data={data}")).is_none());
        }
        // Every cut of a good export.
        let good = migration(&[parameters(b"12345678901234567890", "a", "b", [1, 1, 2])]);
        let data = good.split_once("data=").unwrap().1.replace("%2B", "+");
        let data = data.replace("%2F", "/").replace("%3D", "=");
        let payload = base64::engine::general_purpose::STANDARD
            .decode(&data)
            .unwrap();
        for cut in 0..payload.len() {
            let data = base64::engine::general_purpose::STANDARD.encode(&payload[..cut]);
            let _ = read(&format!("otpauth-migration://offline?data={data}"));
        }
    }

    #[test]
    fn base32_round_trips() {
        assert_eq!(base32(b"12345678901234567890").as_str(), RFC_SECRET);
        assert_eq!(base32(b"f").as_str(), "MY");
        assert_eq!(base32(b"foobar").as_str(), "MZXW6YTBOI");
    }

    #[test]
    fn percent_coding() {
        assert_eq!(percent_encode("a b:c/é"), "a%20b%3Ac%2F%C3%A9");
        assert_eq!(percent_decode("a%20b%3Ac%2F%C3%A9"), "a b:c/é");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz%4"), "%zz%4");
        assert_eq!(percent_decode("%+4"), "%+4");
    }
}
