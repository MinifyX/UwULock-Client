//! Pointing programs at the agent: the line for a shell, `SSH_AUTH_SOCK` for
//! every program of the user, and `~/.ssh/uwulock/config` written from
//! UwUSSH's hosts (only public data: names, addresses, users, public keys).

use std::path::PathBuf;

use serde::Serialize;

use super::keys::ConfigHost;
use crate::vault::VaultState;

/// What the generated config starts with, so it is never mistaken for one
/// the person wrote.
const HEADER: &str = "# Written by UwULock from UwUSSH's hosts. Changes here are overwritten.\n";

/// The line that points a shell at the agent.
pub(crate) fn shell_line(address: &str) -> String {
    if cfg!(windows) {
        format!("$env:SSH_AUTH_SOCK = \"{address}\"")
    } else {
        format!("export SSH_AUTH_SOCK=\"{address}\"")
    }
}

fn home() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

// ── SSH_AUTH_SOCK for everything ───────────────────────────

/// Linux: a file of systemd's user environment (read at the next login).
#[cfg(target_os = "linux")]
fn environment_file() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home().map(|h| h.join(".config")))?;
    Some(config.join("environment.d").join("50-uwulock-ssh.conf"))
}

/// Where `SSH_AUTH_SOCK` is set for every program, shown in the settings.
pub(crate) fn environment_target() -> Option<String> {
    #[cfg(target_os = "linux")]
    return environment_file().map(|p| p.to_string_lossy().into_owned());
    #[cfg(target_os = "macos")]
    return Some("launchctl setenv".into());
    #[cfg(windows)]
    return Some(r"HKCU\Environment".into());
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    None
}

/// Sets (`on`) or removes `SSH_AUTH_SOCK` for every program of the user.
pub(crate) fn set_environment(on: bool, address: &str) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        let file = environment_file().ok_or("no home folder")?;
        if on {
            return refresh_environment(address);
        }
        match std::fs::remove_file(&file) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("couldn't remove {}: {e}", file.display())),
        }
    }
    #[cfg(target_os = "macos")]
    {
        if on {
            return refresh_environment(address);
        }
        run("launchctl", &["unsetenv", "SSH_AUTH_SOCK"])
    }
    #[cfg(windows)]
    {
        if on {
            return refresh_environment(address);
        }
        // `reg` changes the value; the next `setx`-style broadcast isn't
        // needed for a removal to hold at the next login.
        run(
            "reg",
            &["delete", r"HKCU\Environment", "/v", "SSH_AUTH_SOCK", "/f"],
        )
        .or(Ok(()))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = (on, address);
        Err("not on this system".into())
    }
}

/// Sets `SSH_AUTH_SOCK` again, at every start while the setting is on: the
/// socket's path may have moved, and launchctl forgets at a restart.
pub(crate) fn refresh_environment(address: &str) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let file = environment_file().ok_or("no home folder")?;
        let text = format!("# Set by UwULock: its SSH agent.\nSSH_AUTH_SOCK={address}\n");
        if std::fs::read_to_string(&file).is_ok_and(|old| old == text) {
            return Ok(());
        }
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| format!("couldn't make {}: {e}", dir.display()))?;
        }
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o644)
            .open(&file)
            .map_err(|e| format!("couldn't write {}: {e}", file.display()))?;
        std::io::Write::write_all(&mut out, text.as_bytes()).map_err(|e| e.to_string())
    }
    #[cfg(target_os = "macos")]
    {
        run("launchctl", &["setenv", "SSH_AUTH_SOCK", address])
    }
    #[cfg(windows)]
    {
        // setx writes HKCU\Environment and tells running programs.
        run("setx", &["SSH_AUTH_SOCK", address])
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = address;
        Err("not on this system".into())
    }
}

#[cfg(any(target_os = "macos", windows))]
fn run(program: &str, args: &[&str]) -> Result<(), String> {
    let mut command = std::process::Command::new(program);
    command.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: no console flashing up.
        command.creation_flags(0x0800_0000);
    }
    let status = command
        .status()
        .map_err(|e| format!("couldn't run {program}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program} failed ({status})"))
    }
}

// ── The ssh config ─────────────────────────────────────────

fn config_dir() -> Option<PathBuf> {
    Some(home()?.join(".ssh").join("uwulock"))
}

const INCLUDE: &str = "Include ~/.ssh/uwulock/config";

/// What the settings show about the generated config.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ConfigState {
    pub path: String,
    /// UwUSSH's hosts that would go in.
    pub hosts: usize,
    pub written: bool,
    /// `~/.ssh/config` includes it.
    pub included: bool,
    pub include_line: &'static str,
}

/// `None` when UwUSSH's hosts aren't there (no suite space, or locked).
pub(crate) fn config_state(vault: &VaultState, _address: &str) -> Option<ConfigState> {
    let hosts = super::keys::config_hosts(vault)?;
    let dir = config_dir()?;
    let file = dir.join("config");
    Some(ConfigState {
        path: file.to_string_lossy().into_owned(),
        hosts: hosts.len(),
        written: std::fs::read_to_string(&file).is_ok_and(|t| t.starts_with(HEADER)),
        included: includes(),
        include_line: INCLUDE,
    })
}

fn includes() -> bool {
    home()
        .and_then(|h| std::fs::read_to_string(h.join(".ssh").join("config")).ok())
        .is_some_and(|text| text.lines().any(|l| l.trim() == INCLUDE))
}

/// A `Host` alias from a host's name: lower case, only letters, digits and
/// `.-_`, other runs as one `-`.
pub(crate) fn alias(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_matches('-').to_string();
    if out.is_empty() {
        "host".into()
    } else {
        out
    }
}

/// A value ssh reads as one word: no space, quote, `#` or control
/// character.
fn plain(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| !c.is_whitespace() && !c.is_control() && !matches!(c, '"' | '\'' | '#' | '\\'))
}

/// The config's text and the public key files it names (file name, line).
pub(crate) fn render(hosts: &[ConfigHost], address: &str) -> (String, Vec<(String, String)>) {
    let mut text = String::from(HEADER);
    text.push_str("# Included at the end of ~/.ssh/config (after `Match all`), so your own\n");
    text.push_str("# settings there come first:\n");
    text.push_str(&format!("#   {INCLUDE}\n"));
    let mut taken: Vec<String> = Vec::new();
    let mut files = Vec::new();
    for host in hosts {
        if !plain(&host.address) || host.user.as_deref().is_some_and(|u| !plain(u)) {
            text.push_str(&format!(
                "\n# Skipped \"{}\": its address or user has characters ssh can't take.\n",
                alias(&host.name)
            ));
            continue;
        }
        let base = alias(&host.name);
        let mut name = base.clone();
        let mut n = 2;
        while taken.contains(&name) {
            name = format!("{base}-{n}");
            n += 1;
        }
        taken.push(name.clone());
        text.push_str(&format!("\nHost {name}\n  HostName {}\n", host.address));
        if host.port != 22 {
            text.push_str(&format!("  Port {}\n", host.port));
        }
        if let Some(user) = &host.user {
            text.push_str(&format!("  User {user}\n"));
        }
        text.push_str(&format!("  IdentityAgent \"{address}\"\n"));
        if let Some(public) = &host.public_key {
            let file = format!("{name}.pub");
            text.push_str(&format!("  IdentityFile \"~/.ssh/uwulock/{file}\"\n"));
            text.push_str("  IdentitiesOnly yes\n");
            files.push((file, format!("{public}\n")));
        }
    }
    (text, files)
}

/// Writes the config and the public key files (and nothing else) into
/// `~/.ssh/uwulock/`; with `include`, puts the `Include` line at the end of
/// `~/.ssh/config`.
pub(crate) fn write_config(
    hosts: &[ConfigHost],
    address: &str,
    include: bool,
) -> Result<(), String> {
    let dir = config_dir().ok_or("no home folder")?;
    make_private_dir(dir.parent().ok_or("no .ssh folder")?)?;
    make_private_dir(&dir)?;
    let (text, files) = render(hosts, address);
    // Old public key files of hosts that are gone.
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".pub") && !files.iter().any(|(f, _)| *f == name) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    for (file, line) in &files {
        write_private(&dir.join(file), line)?;
    }
    write_private(&dir.join("config"), &text)?;
    if include && !includes() {
        let config = dir.parent().ok_or("no .ssh folder")?.join("config");
        // A config kept elsewhere (dotfiles) is written where it really is.
        let config = std::fs::canonicalize(&config).unwrap_or(config);
        let old = match std::fs::read_to_string(&config) {
            Ok(old) => old,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("couldn't read {}: {e}", config.display())),
        };
        write_private(&config, &with_include(&old))?;
    }
    Ok(())
}

/// `old` with the Include at its end. ssh takes the first value it finds,
/// so everything the person wrote comes first, also for a host UwUSSH knows
/// too. `Match all` ends whatever `Host` or `Match` block came last, which
/// would otherwise make the Include count only inside it.
fn with_include(old: &str) -> String {
    let mut text = old.to_string();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    if !text.is_empty() {
        text.push('\n');
    }
    text.push_str("# UwULock's hosts (UwUSSH), after your own settings.\nMatch all\n");
    text.push_str(INCLUDE);
    text.push('\n');
    text
}

fn make_private_dir(dir: &std::path::Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("couldn't make {}: {e}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

/// Writes a file only the user can read and write (ssh refuses a config
/// others may change), whole or not at all: into a new file beside it,
/// renamed over the old one.
fn write_private(path: &std::path::Path, text: &str) -> Result<(), String> {
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(format!(".uwulock-{}", std::process::id()));
    let temporary = std::path::PathBuf::from(temporary);
    let written = write_new(&temporary, text).and_then(|()| {
        std::fs::rename(&temporary, path)
            .map_err(|e| format!("couldn't write {}: {e}", path.display()))
    });
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written
}

fn write_new(path: &std::path::Path, text: &str) -> Result<(), String> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|e| format!("couldn't write {}: {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    std::io::Write::write_all(&mut file, text.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|e| format!("couldn't write {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(name: &str, address: &str, user: Option<&str>, key: bool) -> ConfigHost {
        ConfigHost {
            name: name.into(),
            address: address.into(),
            port: 22,
            user: user.map(str::to_string),
            public_key: key.then(|| "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA test".into()),
        }
    }

    #[test]
    fn includes_after_the_persons_own_settings() {
        let own = "Host github.com\n  User git\n  IdentityFile ~/.ssh/id_work";
        let text = with_include(own);
        assert!(text.starts_with(own));
        assert!(text.ends_with("\nMatch all\nInclude ~/.ssh/uwulock/config\n"));
        assert_eq!(
            with_include(""),
            "# UwULock's hosts (UwUSSH), after your own settings.\nMatch all\nInclude ~/.ssh/uwulock/config\n"
        );
    }

    #[test]
    fn writes_whole_files() {
        let dir = std::env::temp_dir().join(format!("uwulock-setup-{}", rand::random::<u32>()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config");
        write_private(&file, "one").unwrap();
        write_private(&file, "two").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "two");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn makes_aliases() {
        assert_eq!(alias("Web Server #1"), "web-server-1");
        assert_eq!(alias("  ünïcode  "), "n-code");
        assert_eq!(alias("!!!"), "host");
        assert_eq!(alias("db.prod_2"), "db.prod_2");
    }

    #[test]
    fn renders_hosts() {
        let mut other_port = host("Pi", "10.0.0.9", None, false);
        other_port.port = 2222;
        let (text, files) = render(
            &[
                host("Server 1", "10.0.0.5", Some("root"), true),
                host("server 1", "10.0.0.6", Some("admin"), true),
                other_port,
                host("Bad", "10.0.0.7", Some("evil\n  ProxyCommand x"), false),
            ],
            "/run/user/1000/uwulock/agent.sock",
        );
        assert!(text.starts_with(HEADER));
        assert!(text.contains(
            "\nHost server-1\n  HostName 10.0.0.5\n  User root\n  IdentityAgent \"/run/user/1000/uwulock/agent.sock\"\n  IdentityFile \"~/.ssh/uwulock/server-1.pub\"\n  IdentitiesOnly yes\n"
        ));
        assert!(text.contains("\nHost server-1-2\n  HostName 10.0.0.6\n"));
        assert!(text.contains("\nHost pi\n  HostName 10.0.0.9\n  Port 2222\n  IdentityAgent"));
        assert!(!text.contains("ProxyCommand"));
        assert!(text.contains("# Skipped \"bad\""));
        assert_eq!(
            files.iter().map(|(f, _)| f.as_str()).collect::<Vec<_>>(),
            ["server-1.pub", "server-1-2.pub"]
        );
    }
}
