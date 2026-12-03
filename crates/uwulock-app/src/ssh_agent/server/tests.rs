//! The agent against OpenSSH's own tools: `ssh-add -L`, `ssh-keygen -Y
//! sign`/`verify`, and a login with `ssh` to an `sshd` started for the test
//! (as this user, on a free port). Tests whose tool isn't installed are
//! skipped with a note.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use rand::rngs::OsRng;
use uwulock_core::ssh_agent::public_blob;
use uwulock_core::ssh_agent::ssh_key::private::{Ed25519Keypair, KeypairData, RsaKeypair};
use uwulock_core::ssh_agent::ssh_key::{HashAlg, LineEnding, PrivateKey};
use zeroize::Zeroizing;

use super::super::keys::{Entry, Opened, Source};
use super::super::{Ask, Target};
use super::{listen, Backend, Client, Running};

struct TestBackend {
    keys: Vec<(Entry, String)>,
    allow: bool,
    open: bool,
    asked: Mutex<Vec<Ask>>,
}

impl Backend for TestBackend {
    fn forwarding(&self) -> bool {
        false
    }

    fn vault_open(&self) -> bool {
        self.open
    }

    async fn wait_for_unlock(&self, _client: &Client) -> bool {
        self.open
    }

    async fn offered(&self) -> Vec<Entry> {
        if !self.open {
            return Vec::new();
        }
        self.keys.iter().map(|(entry, _)| entry.clone()).collect()
    }

    async fn authorize(&self, ask: Ask) -> bool {
        self.asked.lock().push(ask);
        self.allow
    }

    fn private(&self, id: &str) -> Option<Opened> {
        let (_, text) = self.keys.iter().find(|(entry, _)| entry.id == id)?;
        Some(Opened {
            text: Zeroizing::new(text.clone()),
            passphrase: None,
        })
    }
}

fn tool(name: &str) -> bool {
    let found = Command::new(name)
        .arg("-V")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok();
    if !found {
        eprintln!("skipped: {name} isn't installed");
    }
    found
}

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let dir = std::env::temp_dir().join(format!(
            "uwulock-agent-{name}-{}-{}",
            std::process::id(),
            rand::random::<u32>()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn key(data: KeypairData, name: &str) -> (Entry, String, PrivateKey) {
    let key = PrivateKey::new(data, "test").unwrap();
    let entry = Entry {
        id: format!("vault:{name}"),
        name: name.into(),
        fingerprint: key.public_key().fingerprint(HashAlg::Sha256).to_string(),
        blob: public_blob(key.public_key()).unwrap(),
        source: Source::Vault,
        reprompt: false,
    };
    let text = key.to_openssh(LineEnding::LF).unwrap().to_string();
    (entry, text, key)
}

fn ed25519(name: &str) -> (Entry, String, PrivateKey) {
    key(
        KeypairData::Ed25519(Ed25519Keypair::random(&mut OsRng)),
        name,
    )
}

fn agent(dir: &Dir, keys: Vec<(Entry, String)>, allow: bool) -> (Arc<TestBackend>, Running) {
    let backend = Arc::new(TestBackend {
        keys,
        allow,
        open: true,
        asked: Mutex::new(Vec::new()),
    });
    let socket = dir.path("agent.sock");
    let running = listen(backend.clone(), socket.to_string_lossy().into_owned()).unwrap();
    (backend, running)
}

fn with_agent(command: &mut Command, running: &Running) -> Output {
    command
        .env("SSH_AUTH_SOCK", &running.path)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn public_line(key: &PrivateKey) -> String {
    key.public_key().to_openssh().unwrap()
}

#[test]
fn lists_keys_to_ssh_add() {
    if !tool("ssh") {
        return;
    }
    let dir = Dir::new("list");
    let (entry, text, key) = ed25519("Homelab");
    let (_, running) = agent(&dir, vec![(entry, text)], true);
    let out = with_agent(Command::new("ssh-add").arg("-L"), &running);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let listed = String::from_utf8_lossy(&out.stdout);
    let expected = public_line(&key);
    let expected = expected.rsplit_once(' ').unwrap().0;
    assert!(listed.starts_with(expected), "{listed}");
    assert!(listed.trim_end().ends_with("Homelab"), "{listed}");
}

#[test]
fn refuses_what_ssh_add_would_change() {
    if !tool("ssh") {
        return;
    }
    let dir = Dir::new("change");
    let (entry, text, _) = ed25519("Homelab");
    let (_, running) = agent(&dir, vec![(entry, text.clone())], true);
    let file = dir.path("id_ed25519");
    std::fs::write(&file, &text).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(!with_agent(Command::new("ssh-add").arg(&file), &running)
        .status
        .success());
    assert!(!with_agent(Command::new("ssh-add").arg("-D"), &running)
        .status
        .success());
}

fn sign_file(running: &Running, dir: &Dir, key: &PrivateKey, namespace: &str) -> Option<PathBuf> {
    let public = dir.path("key.pub");
    std::fs::write(&public, public_line(key)).unwrap();
    let message = dir.path("message.txt");
    std::fs::write(&message, "a commit").unwrap();
    let out = with_agent(
        Command::new("ssh-keygen")
            .args(["-Y", "sign", "-n", namespace, "-f"])
            .arg(&public)
            .arg(&message),
        running,
    );
    out.status.success().then(|| dir.path("message.txt.sig"))
}

fn verify_file(dir: &Dir, key: &PrivateKey, namespace: &str, signature: &Path) -> bool {
    let signers = dir.path("allowed_signers");
    std::fs::write(&signers, format!("me@example.org {}\n", public_line(key))).unwrap();
    let message = std::fs::File::open(dir.path("message.txt")).unwrap();
    Command::new("ssh-keygen")
        .args([
            "-Y",
            "verify",
            "-I",
            "me@example.org",
            "-n",
            namespace,
            "-f",
        ])
        .arg(&signers)
        .arg("-s")
        .arg(signature)
        .stdin(message)
        .output()
        .unwrap()
        .status
        .success()
}

#[test]
fn signs_commits_for_ssh_keygen() {
    if !tool("ssh") {
        return;
    }
    let dir = Dir::new("sign");
    let (entry, text, key) = ed25519("Git");
    let (backend, running) = agent(&dir, vec![(entry, text)], true);
    let signature = sign_file(&running, &dir, &key, "git").expect("ssh-keygen signed");
    assert!(verify_file(&dir, &key, "git", &signature));
    let asked = backend.asked.lock();
    assert_eq!(asked.len(), 1);
    assert_eq!(
        asked[0].target,
        Target::Signature {
            namespace: "git".into()
        }
    );
    // This test's own process is in the chain.
    assert!(asked[0]
        .client
        .chain
        .iter()
        .any(|p| p.pid == std::process::id()));
}

#[test]
fn signs_with_rsa_as_asked() {
    if !tool("ssh") {
        return;
    }
    let dir = Dir::new("rsa");
    let (entry, text, key) = key(
        KeypairData::Rsa(RsaKeypair::random(&mut OsRng, 2048).unwrap()),
        "RSA",
    );
    let (_, running) = agent(&dir, vec![(entry, text)], true);
    let signature = sign_file(&running, &dir, &key, "file").expect("ssh-keygen signed");
    assert!(verify_file(&dir, &key, "file", &signature));
}

#[test]
fn signs_nothing_without_a_yes() {
    if !tool("ssh") {
        return;
    }
    let dir = Dir::new("deny");
    let (entry, text, key) = ed25519("Git");
    let (backend, running) = agent(&dir, vec![(entry, text)], false);
    assert!(sign_file(&running, &dir, &key, "git").is_none());
    assert_eq!(backend.asked.lock().len(), 1);
}

#[test]
fn offers_nothing_while_locked() {
    if !tool("ssh") {
        return;
    }
    let dir = Dir::new("locked");
    let (entry, text, key) = ed25519("Git");
    let backend = Arc::new(TestBackend {
        keys: vec![(entry, text)],
        allow: true,
        open: false,
        asked: Mutex::new(Vec::new()),
    });
    let running = listen(
        backend.clone(),
        dir.path("agent.sock").to_string_lossy().into_owned(),
    )
    .unwrap();
    let out = with_agent(Command::new("ssh-add").arg("-L"), &running);
    // "The agent has no identities."
    assert!(!out.status.success());
    assert!(sign_file(&running, &dir, &key, "git").is_none());
    assert!(backend.asked.lock().is_empty());
}

#[test]
fn keeps_the_socket_private_and_cleans_up() {
    let dir = Dir::new("socket");
    let (entry, text, _) = ed25519("x");
    let socket = dir.path("agent.sock");
    let (_, running) = agent(&dir, vec![(entry, text)], true);
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(&socket).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    // A second agent on the same socket is refused while the first answers.
    let second = listen(
        Arc::new(TestBackend {
            keys: Vec::new(),
            allow: false,
            open: true,
            asked: Mutex::new(Vec::new()),
        }),
        socket.to_string_lossy().into_owned(),
    );
    assert!(second.is_err());
    drop(running);
    assert!(!socket.exists());
}

/// Starts `sshd` as this user on a free port, trusting `key` for logins.
struct Sshd {
    child: std::process::Child,
    port: u16,
    host_key: PrivateKey,
}

impl Drop for Sshd {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn sshd(dir: &Dir, key: &PrivateKey) -> Option<Sshd> {
    let binary = ["/usr/sbin/sshd", "/usr/bin/sshd"]
        .into_iter()
        .find(|p| Path::new(p).exists())?;
    let (_, host_text, host_key) = ed25519("host");
    let host_file = dir.path("host_key");
    std::fs::write(&host_file, host_text).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&host_file, std::fs::Permissions::from_mode(0o600)).unwrap();
    let authorized = dir.path("authorized_keys");
    std::fs::write(&authorized, format!("{}\n", public_line(key))).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let config = dir.path("sshd_config");
    std::fs::write(
        &config,
        format!(
            "ListenAddress 127.0.0.1\nPort {port}\nHostKey {}\nAuthorizedKeysFile {}\n\
             PidFile none\nStrictModes no\nUsePAM no\nPasswordAuthentication no\n\
             KbdInteractiveAuthentication no\nPubkeyAuthentication yes\nLogLevel ERROR\n",
            host_file.display(),
            authorized.display()
        ),
    )
    .unwrap();
    let child = Command::new(binary)
        .args(["-D", "-e", "-f"])
        .arg(&config)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let started = Instant::now();
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        if started.elapsed() > Duration::from_secs(5) {
            eprintln!("skipped: sshd didn't start as this user");
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Some(Sshd {
        child,
        port,
        host_key,
    })
}

#[test]
fn logs_in_with_ssh_and_names_the_server() {
    if !tool("ssh") {
        return;
    }
    let dir = Dir::new("login");
    let (entry, text, key) = ed25519("Server");
    let Some(server) = sshd(&dir, &key) else {
        eprintln!("skipped: no sshd");
        return;
    };
    let (backend, running) = agent(&dir, vec![(entry, text)], true);
    let user = std::env::var("USER").unwrap_or_else(|_| "root".into());
    let out = with_agent(
        Command::new("ssh")
            .args(["-F", "/dev/null", "-o", "BatchMode=yes"])
            .arg("-o")
            .arg(format!(
                "UserKnownHostsFile={}",
                dir.path("known_hosts").display()
            ))
            .args(["-o", "StrictHostKeyChecking=no", "-o", "IdentitiesOnly=no"])
            .arg("-p")
            .arg(server.port.to_string())
            .arg(format!("{user}@127.0.0.1"))
            .arg("echo uwulock-ok"),
        &running,
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() && !stdout.contains("uwulock-ok") {
        let stderr = String::from_utf8_lossy(&out.stderr);
        // sshd may not let an unprivileged user log in on some systems.
        if backend.asked.lock().is_empty() {
            eprintln!("skipped: the login never reached the agent: {stderr}");
            return;
        }
        panic!("ssh failed: {stderr}");
    }
    assert!(stdout.contains("uwulock-ok"));
    let asked = backend.asked.lock();
    assert_eq!(asked.len(), 1);
    assert_eq!(
        asked[0].target,
        Target::Login {
            user,
            host_fingerprint: Some(
                server
                    .host_key
                    .public_key()
                    .fingerprint(HashAlg::Sha256)
                    .to_string()
            ),
            verified: true,
        }
    );
}
