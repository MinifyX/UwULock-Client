//! Who is on the other end of an agent connection, as far as the system
//! says: the process and its parents (`ssh ← claude ← bash`). A hint for
//! the person, never proof (docs/ssh-agent.md, threat model): any program of
//! the same user can start `ssh`.
//!
//! The **anchor** is what a grant ("15 Minuten erlauben") is tied to: the
//! nearest parent that is an app UwULock knows (Claude Code, VS Code, …),
//! else the direct parent of the asking process. A grant then covers that
//! one Claude session or that one shell, not every program of the user. It
//! is identified by pid **and** start time, so a reused pid doesn't inherit
//! it.

use serde::Serialize;

/// How many processes up the chain is followed.
const DEPTH: usize = 8;

/// One process in the chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Proc {
    pub pid: u32,
    /// The program's name, shown as is (escaped by `shown`).
    pub name: String,
}

/// A process that outlives a single `ssh`: what a grant is tied to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Anchor {
    pub pid: u32,
    /// When it started, in the system's own unit; 0 when unknown.
    pub start: u64,
}

/// Who asks.
#[derive(Debug, Clone, Default)]
pub(crate) struct Client {
    /// The asking process first, then its parents.
    pub chain: Vec<Proc>,
    /// An app UwULock knows in the chain: "Claude Code", "VS Code", …
    pub app: Option<&'static str>,
    pub anchor: Option<Anchor>,
}

/// The apps UwULock names: a process name (lower case, without `.exe`) and
/// how it is shown.
const KNOWN: &[(&str, &str)] = &[
    ("claude", "Claude Code"),
    ("code", "VS Code"),
    ("code-oss", "VS Code"),
    ("codium", "VSCodium"),
    ("cursor", "Cursor"),
    ("zed", "Zed"),
    ("git", "Git"),
    ("idea", "IntelliJ IDEA"),
    ("rustrover", "RustRover"),
    ("webstorm", "WebStorm"),
    ("pycharm", "PyCharm"),
];

/// Interpreters whose own name says nothing: the script's name is used.
const INTERPRETERS: &[&str] = &["node", "bun", "deno", "python", "python3", "ruby", "perl"];

pub(crate) fn known_app(name: &str) -> Option<&'static str> {
    let name = name.to_ascii_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    KNOWN
        .iter()
        .find(|(process, _)| *process == name)
        .map(|(_, shown)| *shown)
}

/// The name to show for a process: its program, or for an interpreter the
/// script it runs (`node …/claude-code/cli.js` → `claude`).
pub(crate) fn display_name(program: &str, args: &[String]) -> String {
    let base = basename(program);
    let lower = base.to_ascii_lowercase();
    let lower = lower.strip_suffix(".exe").unwrap_or(&lower);
    if INTERPRETERS.contains(&lower) {
        for arg in args.iter().skip(1).filter(|a| !a.starts_with('-')) {
            if arg.contains("claude-code") || basename(arg) == "claude" {
                return "claude".into();
            }
            let script = basename(arg);
            let script = script
                .strip_suffix(".js")
                .or_else(|| script.strip_suffix(".mjs"))
                .or_else(|| script.strip_suffix(".py"))
                .unwrap_or(script);
            if !script.is_empty() {
                return script.to_string();
            }
        }
    }
    base.to_string()
}

fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Puts a chain together from what the system says about each process:
/// `(pid, parent, name, start)`.
pub(crate) fn client_from(chain: Vec<(u32, u32, String, u64)>) -> Client {
    let app = chain.iter().find_map(|(_, _, name, _)| known_app(name));
    // Never the asking process itself (an `ssh` lives for one connection);
    // the nearest known app, but not Git (one git command each time).
    let anchor = chain
        .iter()
        .skip(1)
        .find(|(_, _, name, _)| known_app(name).is_some_and(|app| app != "Git"))
        .or_else(|| chain.get(1))
        .filter(|(_, parent, name, _)| may_anchor(*parent, name))
        .map(|(pid, _, _, start)| Anchor {
            pid: *pid,
            start: *start,
        });
    Client {
        chain: chain
            .into_iter()
            .map(|(pid, _, name, _)| Proc {
                pid,
                name: super::shown(&name),
            })
            .collect(),
        app,
        anchor,
    }
}

/// Processes that stand for the whole session rather than one program: a
/// grant on them would cover everything of the user, and orphans are handed
/// to some of them (`systemd --user` is a subreaper), so a stranger could
/// end up with the same pid and start time.
const SESSION: &[&str] = &[
    "systemd",
    "init",
    "launchd",
    "explorer.exe",
    "services.exe",
    "svchost.exe",
    "gnome-session",
    "gnome-session-binary",
    "gnome-shell",
    "plasmashell",
    "ksmserver",
    "kwin_wayland",
    "kwin_x11",
    "startplasma-wayland",
    "startplasma-x11",
    "xdg-desktop-portal",
    "dbus-daemon",
    "sshd",
    "sshd-session",
    "login",
];

/// Whether a process may carry a grant: not a session-wide one, not one
/// whose parent is the system's first process.
fn may_anchor(parent: u32, name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    parent > 1 && !SESSION.contains(&lower.as_str())
}

/// Follows `pid` up through its parents with `info` (pid → parent, name,
/// start), at most [`DEPTH`] steps, stopping at pid 0/1 and at loops.
pub(crate) fn walk(
    pid: u32,
    mut info: impl FnMut(u32) -> Option<(u32, String, u64)>,
) -> Vec<(u32, u32, String, u64)> {
    let mut chain: Vec<(u32, u32, String, u64)> = Vec::new();
    let mut next = pid;
    while chain.len() < DEPTH && next > 1 && !chain.iter().any(|(p, ..)| *p == next) {
        let Some((parent, name, start)) = info(next) else {
            break;
        };
        chain.push((next, parent, name, start));
        next = parent;
    }
    chain
}

// ── Linux ──────────────────────────────────────────────────

#[cfg(target_os = "linux")]
pub(crate) fn client_of(pid: u32) -> Client {
    client_from(walk(pid, linux_info))
}

/// From `/proc/<pid>/stat` and `cmdline`: the parent, the shown name and the
/// start time (clock ticks after boot).
#[cfg(target_os = "linux")]
fn linux_info(pid: u32) -> Option<(u32, String, u64)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // `pid (comm) state ppid …`: comm may hold spaces and parentheses.
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    let comm = stat.get(open + 1..close)?.to_string();
    let fields: Vec<&str> = stat.get(close + 2..)?.split(' ').collect();
    let parent = fields.get(1)?.parse().ok()?;
    let start = fields.get(19).and_then(|s| s.parse().ok()).unwrap_or(0);
    let args: Vec<String> = std::fs::read(format!("/proc/{pid}/cmdline"))
        .map(|bytes| {
            bytes
                .split(|b| *b == 0)
                .filter(|a| !a.is_empty())
                .map(|a| String::from_utf8_lossy(a).into_owned())
                .collect()
        })
        .unwrap_or_default();
    let program = std::fs::read_link(format!("/proc/{pid}/exe"))
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| comm.clone());
    // Claude Code names its process "claude" whatever runs it.
    let name = if comm == "claude" {
        comm
    } else {
        display_name(&program, &args)
    };
    Some((parent, name, start))
}

// ── macOS ──────────────────────────────────────────────────

#[cfg(target_os = "macos")]
pub(crate) fn client_of(pid: u32) -> Client {
    client_from(walk(pid, mac_info))
}

#[cfg(target_os = "macos")]
fn mac_info(pid: u32) -> Option<(u32, String, u64)> {
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: `info` is a proc_bsdinfo of the size passed.
    let read = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut info as *mut libc::proc_bsdinfo).cast(),
            size,
        )
    };
    if read != size {
        return None;
    }
    let mut path = [0u8; 4096];
    // SAFETY: the buffer is as long as passed.
    let len = unsafe {
        libc::proc_pidpath(
            pid as libc::c_int,
            path.as_mut_ptr().cast(),
            path.len() as u32,
        )
    };
    let program = if len > 0 {
        String::from_utf8_lossy(&path[..len as usize]).into_owned()
    } else {
        let comm: Vec<u8> = info
            .pbi_comm
            .iter()
            .take_while(|c| **c != 0)
            .map(|c| *c as u8)
            .collect();
        String::from_utf8_lossy(&comm).into_owned()
    };
    Some((
        info.pbi_ppid,
        display_name(&program, &[]),
        info.pbi_start_tvsec,
    ))
}

// ── Windows ────────────────────────────────────────────────

#[cfg(windows)]
pub(crate) fn client_of(pid: u32) -> Client {
    let table = windows_processes();
    let mut client = client_from(walk(pid, |pid| {
        let (parent, name) = table.get(&pid)?.clone();
        Some((parent, name, windows_start(pid)))
    }));
    // Any program of the user can start a process with a parent of its
    // choosing (PROC_THREAD_ATTRIBUTE_PARENT_PROCESS), so the chain can't
    // carry a grant on Windows: every signature asks.
    client.anchor = None;
    client
}

/// Every process: pid → (parent, program name), from a Toolhelp snapshot.
#[cfg(windows)]
fn windows_processes() -> std::collections::HashMap<u32, (u32, String)> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    let mut table = std::collections::HashMap::new();
    // SAFETY: plain Toolhelp calls on a snapshot handle closed below.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return table;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snapshot, &mut entry) != 0;
        while ok {
            let len = entry
                .szExeFile
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            table.insert(
                entry.th32ProcessID,
                (entry.th32ParentProcessID, display_name(&name, &[])),
            );
            ok = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    table
}

/// A process's creation time (100 ns since 1601), 0 when it can't be read.
#[cfg(windows)]
fn windows_start(pid: u32) -> u64 {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: the handle is checked and closed; the FILETIMEs are written by
    // the call.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return 0;
        }
        let mut created: FILETIME = std::mem::zeroed();
        let mut other: FILETIME = std::mem::zeroed();
        let (mut kernel, mut user) = (other, other);
        let ok = GetProcessTimes(handle, &mut created, &mut other, &mut kernel, &mut user);
        CloseHandle(handle);
        if ok == 0 {
            return 0;
        }
        (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_interpreted_scripts() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            display_name(
                "/usr/bin/node",
                &args(&[
                    "node",
                    "/usr/lib/node_modules/@anthropic-ai/claude-code/cli.js"
                ])
            ),
            "claude"
        );
        assert_eq!(
            display_name(
                "/usr/bin/python3",
                &args(&["python3", "-u", "/opt/deploy.py"])
            ),
            "deploy"
        );
        assert_eq!(
            display_name("/usr/bin/ssh", &args(&["ssh", "server1"])),
            "ssh"
        );
        assert_eq!(
            display_name(r"C:\Windows\System32\OpenSSH\ssh.exe", &[]),
            "ssh.exe"
        );
        assert_eq!(known_app("Code.exe"), Some("VS Code"));
        assert_eq!(known_app("claude"), Some("Claude Code"));
        assert_eq!(known_app("bash"), None);
    }

    #[test]
    fn anchors_grants_on_the_app_or_the_parent() {
        let claude = client_from(vec![
            (40, 30, "ssh".into(), 4),
            (30, 20, "bash".into(), 3),
            (20, 10, "claude".into(), 2),
            (10, 1, "konsole".into(), 1),
        ]);
        assert_eq!(claude.app, Some("Claude Code"));
        assert_eq!(claude.anchor, Some(Anchor { pid: 20, start: 2 }));

        let shell = client_from(vec![(40, 30, "ssh".into(), 4), (30, 25, "bash".into(), 3)]);
        assert_eq!(shell.app, None);
        assert_eq!(shell.anchor, Some(Anchor { pid: 30, start: 3 }));

        // Started straight from the session: nothing to tie a grant to.
        let service = client_from(vec![
            (40, 30, "ssh".into(), 4),
            (30, 1, "systemd".into(), 3),
        ]);
        assert_eq!(service.anchor, None);
        let orphan = client_from(vec![(40, 30, "ssh".into(), 4), (30, 1, "bash".into(), 3)]);
        assert_eq!(orphan.anchor, None);
        let alone = client_from(vec![(40, 1, "ssh".into(), 4)]);
        assert_eq!(alone.anchor, None);

        // Git isn't an anchor: Claude above it is.
        let git = client_from(vec![
            (50, 40, "ssh".into(), 5),
            (40, 30, "git".into(), 4),
            (30, 20, "claude".into(), 3),
            (20, 10, "bash".into(), 2),
        ]);
        assert_eq!(git.anchor, Some(Anchor { pid: 30, start: 3 }));
    }

    #[test]
    fn walks_up_without_looping() {
        let chain = walk(5, |pid| match pid {
            5 => Some((4, "a".into(), 0)),
            4 => Some((5, "b".into(), 0)),
            _ => None,
        });
        assert_eq!(chain.len(), 2);
        let long = walk(100, |pid| Some((pid - 1, "x".into(), 0)));
        assert_eq!(long.len(), DEPTH);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reads_this_process() {
        let me = client_of(std::process::id());
        assert_eq!(me.chain.first().map(|p| p.pid), Some(std::process::id()));
        assert!(me.anchor.is_some());
    }
}
