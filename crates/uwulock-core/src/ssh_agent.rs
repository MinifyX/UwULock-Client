//! The ssh-agent protocol, the part UwULock's agent speaks
//! (draft-miller-ssh-agent, OpenSSH's `PROTOCOL.agent`): listing keys,
//! signing, and `session-bind@openssh.com`. No I/O: the desktop app reads a
//! frame, hands it to [`Request::parse`], and writes what the answer
//! functions here make.
//!
//! - Keys are never added, removed, locked or unlocked through the socket;
//!   such requests get [`failure`].
//! - RSA signs with SHA-256 or SHA-512 only, as the client's flags ask;
//!   a plain `ssh-rsa` (SHA-1) request is refused.
//! - What is signed is looked at ([`Purpose`]) so the person can be told
//!   what for: a login to a server (and as whom), a file or commit signature
//!   (`SSHSIG`), or something else.
//!
//! Design and threat model: docs/ssh-agent.md.

/// The SSH key types, for the app's side of the agent.
pub use ssh_key;
use ssh_key::private::KeypairData;
use ssh_key::{Algorithm, HashAlg, PrivateKey, PublicKey, Signature};

use crate::Error;

/// The longest frame read: OpenSSH's own agent allows 256 KiB.
pub const MAX_FRAME: usize = 256 * 1024;

const FAILURE: u8 = 5;
const SUCCESS: u8 = 6;
const REQUEST_IDENTITIES: u8 = 11;
const IDENTITIES_ANSWER: u8 = 12;
const SIGN_REQUEST: u8 = 13;
const SIGN_RESPONSE: u8 = 14;
const EXTENSION: u8 = 27;

/// Sign request flags (`SSH_AGENT_RSA_SHA2_256`, `_512`).
const RSA_SHA2_256: u32 = 2;
const RSA_SHA2_512: u32 = 4;

/// `SSH_MSG_USERAUTH_REQUEST`, which a login signature is over.
const USERAUTH_REQUEST: u8 = 50;

/// What a client asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Identities,
    Sign {
        /// The public key, as the wire has it.
        key: Vec<u8>,
        data: Vec<u8>,
        flags: u32,
    },
    SessionBind(SessionBind),
    /// An extension UwULock doesn't speak.
    Extension(String),
    /// Anything else: adding, removing, locking, smartcards, …
    Other(u8),
}

/// `session-bind@openssh.com`: the server a connection is for. OpenSSH ≥ 8.9
/// sends it right after the key exchange, signed by the server's host key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionBind {
    /// The server's host key, as the wire has it.
    pub host_key: Vec<u8>,
    pub session_id: Vec<u8>,
    /// The host key's signature over `session_id`.
    pub signature: Vec<u8>,
    /// The connection comes through a forwarded agent: the request is from
    /// another machine.
    pub forwarding: bool,
}

impl SessionBind {
    /// Whether the host key really signed the session id. A client can still
    /// name any server it has a signature of; this only keeps out what is
    /// made up.
    pub fn verify(&self) -> Result<(), Error> {
        let key = PublicKey::from_bytes(&self.host_key).map_err(ssh_error)?;
        let signature = decode_signature(&self.signature)?;
        rsa::signature::Verifier::verify(key.key_data(), &self.session_id, &signature)
            .map_err(|_| Error::Crypto("the host key's signature doesn't match".into()))
    }

    /// `SHA256:…` of the host key, as `ssh-keygen -l` and known_hosts
    /// records show it.
    pub fn host_fingerprint(&self) -> Option<String> {
        fingerprint_of_blob(&self.host_key)
    }
}

impl Request {
    /// One frame's body (the bytes after the length).
    pub fn parse(body: &[u8]) -> Result<Request, Error> {
        let mut r = Reader(body);
        let kind = r.u8()?;
        let request = match kind {
            REQUEST_IDENTITIES => Request::Identities,
            SIGN_REQUEST => Request::Sign {
                key: r.string()?.to_vec(),
                data: r.string()?.to_vec(),
                flags: r.u32()?,
            },
            EXTENSION => {
                let name = String::from_utf8_lossy(r.string()?).into_owned();
                if name != "session-bind@openssh.com" {
                    return Ok(Request::Extension(name));
                }
                Request::SessionBind(SessionBind {
                    host_key: r.string()?.to_vec(),
                    session_id: r.string()?.to_vec(),
                    signature: r.string()?.to_vec(),
                    forwarding: r.u8()? != 0,
                })
            }
            other => return Ok(Request::Other(other)),
        };
        if !r.0.is_empty() {
            return Err(malformed());
        }
        Ok(request)
    }
}

/// `SSH_AGENT_FAILURE`.
pub fn failure() -> Vec<u8> {
    frame(&[FAILURE])
}

/// `SSH_AGENT_SUCCESS`.
pub fn success() -> Vec<u8> {
    frame(&[SUCCESS])
}

/// A key the agent lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub key: Vec<u8>,
    pub comment: String,
}

/// `SSH_AGENT_IDENTITIES_ANSWER`.
pub fn identities(list: &[Identity]) -> Vec<u8> {
    let mut body = vec![IDENTITIES_ANSWER];
    put_u32(&mut body, list.len() as u32);
    for identity in list {
        put_string(&mut body, &identity.key);
        put_string(&mut body, identity.comment.as_bytes());
    }
    frame(&body)
}

/// `SSH_AGENT_SIGN_RESPONSE`.
pub fn signed(signature: &[u8]) -> Vec<u8> {
    let mut body = vec![SIGN_RESPONSE];
    put_string(&mut body, signature);
    frame(&body)
}

/// A frame's length, from its first four bytes: `None` when it is longer
/// than [`MAX_FRAME`] or empty.
pub fn frame_len(head: [u8; 4]) -> Option<usize> {
    let len = u32::from_be_bytes(head) as usize;
    (1..=MAX_FRAME).contains(&len).then_some(len)
}

fn frame(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 4);
    put_u32(&mut out, body.len() as u32);
    out.extend_from_slice(body);
    out
}

// ── Signing ────────────────────────────────────────────────

/// Signs `data` with `key` as the request's `flags` ask, and returns the
/// signature as the wire has it (`string algorithm, string blob`). The key
/// must be decrypted.
pub fn sign(key: &PrivateKey, data: &[u8], flags: u32) -> Result<Vec<u8>, Error> {
    if key.is_encrypted() {
        return Err(Error::Crypto("the key is still encrypted".into()));
    }
    let signature = match key.key_data() {
        KeypairData::Rsa(pair) => {
            use rsa::signature::{SignatureEncoding, Signer};
            let private = rsa_key(pair)?;
            let (hash, bytes) = if flags & RSA_SHA2_512 != 0 {
                let signer = rsa::pkcs1v15::SigningKey::<sha2::Sha512>::new(private);
                (
                    HashAlg::Sha512,
                    signer.try_sign(data).map_err(sign_error)?.to_vec(),
                )
            } else if flags & RSA_SHA2_256 != 0 {
                let signer = rsa::pkcs1v15::SigningKey::<sha2::Sha256>::new(private);
                (
                    HashAlg::Sha256,
                    signer.try_sign(data).map_err(sign_error)?.to_vec(),
                )
            } else {
                return Err(Error::Unsupported(
                    "RSA signatures with SHA-1 (ssh-rsa)".into(),
                ));
            };
            Signature::new(Algorithm::Rsa { hash: Some(hash) }, bytes).map_err(ssh_error)?
        }
        KeypairData::Ed25519(_) | KeypairData::Ecdsa(_) => {
            rsa::signature::Signer::try_sign(key, data).map_err(sign_error)?
        }
        other => {
            return Err(Error::Unsupported(format!(
                "signing with {} keys",
                other
                    .algorithm()
                    .map(|a| a.to_string())
                    .unwrap_or_else(|_| "these".into())
            )))
        }
    };
    let mut out = Vec::new();
    put_string(&mut out, signature.algorithm().as_str().as_bytes());
    put_string(&mut out, signature.as_bytes());
    Ok(out)
}

/// The RSA key for signing. Not through ssh-key's own conversion: 0.6.7
/// passes the prime `p` twice instead of `p` and `q`, and every key fails.
fn rsa_key(pair: &ssh_key::private::RsaKeypair) -> Result<rsa::RsaPrivateKey, Error> {
    let uint = |m: &ssh_key::Mpint| {
        m.as_positive_bytes()
            .map(rsa::BigUint::from_bytes_be)
            .ok_or_else(|| Error::Crypto("SSH key: a negative RSA number".into()))
    };
    let key = rsa::RsaPrivateKey::from_components(
        uint(&pair.public.n)?,
        uint(&pair.public.e)?,
        uint(&pair.private.d)?,
        vec![uint(&pair.private.p)?, uint(&pair.private.q)?],
    )
    .map_err(ssh_error)?;
    if rsa::traits::PublicKeyParts::size(&key) * 8 < 2048 {
        return Err(Error::Unsupported("RSA keys shorter than 2048 bits".into()));
    }
    Ok(key)
}

/// Opens an OpenSSH private key, with its passphrase when it has one.
pub fn open_key(text: &str, passphrase: Option<&str>) -> Result<PrivateKey, Error> {
    let key = PrivateKey::from_openssh(text.trim()).map_err(ssh_error)?;
    if !key.is_encrypted() {
        return Ok(key);
    }
    let passphrase =
        passphrase.ok_or_else(|| Error::Crypto("the key needs its passphrase".into()))?;
    key.decrypt(passphrase)
        .map_err(|_| Error::Crypto("the passphrase doesn't open the key".into()))
}

/// The public key as the wire has it.
pub fn public_blob(key: &PublicKey) -> Result<Vec<u8>, Error> {
    key.to_bytes().map_err(ssh_error)
}

/// `SHA256:…` of a public key on the wire.
pub fn fingerprint_of_blob(blob: &[u8]) -> Option<String> {
    Some(
        PublicKey::from_bytes(blob)
            .ok()?
            .fingerprint(HashAlg::Sha256)
            .to_string(),
    )
}

fn decode_signature(bytes: &[u8]) -> Result<Signature, Error> {
    let mut r = Reader(bytes);
    let algorithm = std::str::from_utf8(r.string()?).map_err(|_| malformed())?;
    let algorithm = Algorithm::new(algorithm).map_err(ssh_error)?;
    let data = r.string()?.to_vec();
    if !r.0.is_empty() {
        return Err(malformed());
    }
    Signature::new(algorithm, data).map_err(ssh_error)
}

// ── What is signed ─────────────────────────────────────────

/// What a sign request is for, as far as its data says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Purpose {
    /// A login (`publickey` user authentication).
    Login {
        session_id: Vec<u8>,
        user: String,
        /// `publickey-hostbound-v00@openssh.com`: the server's host key, in
        /// the signed data itself.
        host_key: Option<Vec<u8>>,
    },
    /// `ssh-keygen -Y sign`: a file, a Git commit or tag.
    Sshsig {
        namespace: String,
    },
    Other,
}

impl Purpose {
    pub fn of(data: &[u8]) -> Purpose {
        if let Some(rest) = data.strip_prefix(b"SSHSIG") {
            // What `ssh-keygen -Y sign` has signed (PROTOCOL.sshsig): the
            // preamble, the namespace, reserved, the hash and the hash.
            let mut r = Reader(rest);
            return match r.string() {
                Ok(namespace) => Purpose::Sshsig {
                    namespace: String::from_utf8_lossy(namespace).into_owned(),
                },
                Err(_) => Purpose::Other,
            };
        }
        Self::login(data).unwrap_or(Purpose::Other)
    }

    fn login(data: &[u8]) -> Option<Purpose> {
        let mut r = Reader(data);
        let session_id = r.string().ok()?.to_vec();
        if r.u8().ok()? != USERAUTH_REQUEST {
            return None;
        }
        let user = String::from_utf8_lossy(r.string().ok()?).into_owned();
        let _service = r.string().ok()?;
        let method = r.string().ok()?;
        let hostbound = match method {
            b"publickey" => false,
            b"publickey-hostbound-v00@openssh.com" => true,
            _ => return None,
        };
        if r.u8().ok()? != 1 {
            return None;
        }
        let _algorithm = r.string().ok()?;
        let _key = r.string().ok()?;
        let host_key = if hostbound {
            Some(r.string().ok()?.to_vec())
        } else {
            None
        };
        r.0.is_empty().then_some(Purpose::Login {
            session_id,
            user,
            host_key,
        })
    }
}

// ── Bytes ──────────────────────────────────────────────────

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        if self.0.len() < n {
            return Err(malformed());
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }

    fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, Error> {
        let bytes = self.take(4)?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn string(&mut self) -> Result<&'a [u8], Error> {
        let len = self.u32()? as usize;
        self.take(len)
    }
}

fn put_u32(out: &mut Vec<u8>, n: u32) {
    out.extend_from_slice(&n.to_be_bytes());
}

fn put_string(out: &mut Vec<u8>, bytes: &[u8]) {
    put_u32(out, bytes.len() as u32);
    out.extend_from_slice(bytes);
}

fn malformed() -> Error {
    Error::Crypto("malformed ssh-agent message".into())
}

fn ssh_error(error: impl std::fmt::Display) -> Error {
    Error::Crypto(format!("SSH key: {error}"))
}

fn sign_error(_: impl std::fmt::Debug) -> Error {
    Error::Crypto("signing failed".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::OsRng;
    use rsa::signature::Verifier;
    use ssh_key::private::{EcdsaKeypair, Ed25519Keypair, RsaKeypair};
    use ssh_key::EcdsaCurve;

    fn body(frame: &[u8]) -> &[u8] {
        let len = frame_len(frame[..4].try_into().unwrap()).unwrap();
        assert_eq!(len, frame.len() - 4);
        &frame[4..]
    }

    fn string(bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        put_string(&mut out, bytes);
        out
    }

    fn ed25519() -> PrivateKey {
        PrivateKey::new(
            KeypairData::Ed25519(Ed25519Keypair::random(&mut OsRng)),
            "test",
        )
        .unwrap()
    }

    fn verify(key: &PrivateKey, data: &[u8], wire: &[u8]) -> Signature {
        let signature = decode_signature(wire).unwrap();
        key.public_key()
            .key_data()
            .verify(data, &signature)
            .expect("the signature verifies");
        signature
    }

    #[test]
    fn parses_requests() {
        assert_eq!(Request::parse(&[11]).unwrap(), Request::Identities);
        let mut sign = vec![13];
        sign.extend(string(b"key"));
        sign.extend(string(b"data"));
        sign.extend(4u32.to_be_bytes());
        assert_eq!(
            Request::parse(&sign).unwrap(),
            Request::Sign {
                key: b"key".to_vec(),
                data: b"data".to_vec(),
                flags: 4
            }
        );
        // Adding a key, removing all: refused by the caller.
        assert_eq!(Request::parse(&[17]).unwrap(), Request::Other(17));
        assert_eq!(Request::parse(&[19]).unwrap(), Request::Other(19));
        let mut query = vec![27];
        query.extend(string(b"query"));
        assert_eq!(
            Request::parse(&query).unwrap(),
            Request::Extension("query".into())
        );
    }

    #[test]
    fn refuses_what_is_cut_short_or_too_long() {
        assert!(Request::parse(&[]).is_err());
        assert!(Request::parse(&[13, 0, 0, 0, 9, 1]).is_err());
        // Trailing bytes after a sign request.
        let mut sign = vec![13];
        sign.extend(string(b"k"));
        sign.extend(string(b"d"));
        sign.extend(0u32.to_be_bytes());
        sign.push(0);
        assert!(Request::parse(&sign).is_err());
        assert_eq!(frame_len([0, 0, 0, 0]), None);
        assert_eq!(frame_len((MAX_FRAME as u32 + 1).to_be_bytes()), None);
        assert_eq!(frame_len((MAX_FRAME as u32).to_be_bytes()), Some(MAX_FRAME));
    }

    #[test]
    fn answers_identities() {
        let key = ed25519();
        let blob = public_blob(key.public_key()).unwrap();
        let answer = identities(&[Identity {
            key: blob.clone(),
            comment: "Homelab".into(),
        }]);
        let mut r = Reader(body(&answer));
        assert_eq!(r.u8().unwrap(), IDENTITIES_ANSWER);
        assert_eq!(r.u32().unwrap(), 1);
        assert_eq!(r.string().unwrap(), blob.as_slice());
        assert_eq!(r.string().unwrap(), b"Homelab");
        assert!(r.0.is_empty());
        assert_eq!(body(&failure()), &[FAILURE]);
        assert_eq!(body(&success()), &[SUCCESS]);
    }

    #[test]
    fn signs_with_ed25519() {
        let key = ed25519();
        let wire = sign(&key, b"hello", 0).unwrap();
        let signature = verify(&key, b"hello", &wire);
        assert_eq!(signature.algorithm(), Algorithm::Ed25519);
        let response = signed(&wire);
        let mut r = Reader(body(&response));
        assert_eq!(r.u8().unwrap(), SIGN_RESPONSE);
        assert_eq!(r.string().unwrap(), wire.as_slice());
    }

    #[test]
    fn signs_with_ecdsa() {
        for curve in [EcdsaCurve::NistP256, EcdsaCurve::NistP384] {
            let pair = EcdsaKeypair::random(&mut OsRng, curve).unwrap();
            let key = PrivateKey::new(KeypairData::Ecdsa(pair), "").unwrap();
            let wire = sign(&key, b"hello", 0).unwrap();
            verify(&key, b"hello", &wire);
        }
    }

    #[test]
    fn signs_with_rsa_sha2_only() {
        let pair = RsaKeypair::random(&mut OsRng, 2048).unwrap();
        let key = PrivateKey::new(KeypairData::Rsa(pair), "").unwrap();
        let sha256 = verify(&key, b"hi", &sign(&key, b"hi", RSA_SHA2_256).unwrap());
        assert_eq!(
            sha256.algorithm(),
            Algorithm::Rsa {
                hash: Some(HashAlg::Sha256)
            }
        );
        let sha512 = verify(&key, b"hi", &sign(&key, b"hi", RSA_SHA2_512).unwrap());
        assert_eq!(
            sha512.algorithm(),
            Algorithm::Rsa {
                hash: Some(HashAlg::Sha512)
            }
        );
        assert!(matches!(sign(&key, b"hi", 0), Err(Error::Unsupported(_))));
    }

    #[test]
    fn opens_encrypted_keys_with_their_passphrase() {
        let text = ed25519()
            .encrypt(&mut OsRng, "secret")
            .unwrap()
            .to_openssh(ssh_key::LineEnding::LF)
            .unwrap();
        assert!(open_key(&text, None).is_err());
        assert!(open_key(&text, Some("wrong")).is_err());
        let key = open_key(&text, Some("secret")).unwrap();
        verify(&key, b"x", &sign(&key, b"x", 0).unwrap());
        assert!(sign(&PrivateKey::from_openssh(&*text).unwrap(), b"x", 0).is_err());
    }

    #[test]
    fn checks_session_binds() {
        let host = ed25519();
        let session_id = b"0123456789abcdef0123456789abcdef".to_vec();
        let bind = SessionBind {
            host_key: public_blob(host.public_key()).unwrap(),
            session_id: session_id.clone(),
            signature: sign(&host, &session_id, 0).unwrap(),
            forwarding: false,
        };
        bind.verify().unwrap();
        assert_eq!(
            bind.host_fingerprint().unwrap(),
            host.public_key().fingerprint(HashAlg::Sha256).to_string()
        );
        let forged = SessionBind {
            session_id: b"another session".to_vec(),
            ..bind.clone()
        };
        assert!(forged.verify().is_err());

        let mut message = vec![27];
        message.extend(string(b"session-bind@openssh.com"));
        message.extend(string(&bind.host_key));
        message.extend(string(&bind.session_id));
        message.extend(string(&bind.signature));
        message.push(1);
        assert_eq!(
            Request::parse(&message).unwrap(),
            Request::SessionBind(SessionBind {
                forwarding: true,
                ..bind
            })
        );
    }

    fn userauth(method: &[u8], host_key: Option<&[u8]>) -> Vec<u8> {
        let mut data = string(b"session");
        data.push(USERAUTH_REQUEST);
        data.extend(string(b"root"));
        data.extend(string(b"ssh-connection"));
        data.extend(string(method));
        data.push(1);
        data.extend(string(b"ssh-ed25519"));
        data.extend(string(b"key blob"));
        if let Some(host_key) = host_key {
            data.extend(string(host_key));
        }
        data
    }

    #[test]
    fn tells_what_is_signed() {
        assert_eq!(
            Purpose::of(&userauth(b"publickey", None)),
            Purpose::Login {
                session_id: b"session".to_vec(),
                user: "root".into(),
                host_key: None
            }
        );
        assert_eq!(
            Purpose::of(&userauth(
                b"publickey-hostbound-v00@openssh.com",
                Some(b"host")
            )),
            Purpose::Login {
                session_id: b"session".to_vec(),
                user: "root".into(),
                host_key: Some(b"host".to_vec())
            }
        );
        assert_eq!(Purpose::of(&userauth(b"password", None)), Purpose::Other);

        let mut sshsig = b"SSHSIG".to_vec();
        sshsig.extend(string(b"git"));
        sshsig.extend(string(b""));
        sshsig.extend(string(b"sha512"));
        sshsig.extend(string(b"hash"));
        assert_eq!(
            Purpose::of(&sshsig),
            Purpose::Sshsig {
                namespace: "git".into()
            }
        );
        assert_eq!(Purpose::of(b"anything"), Purpose::Other);
    }
}
