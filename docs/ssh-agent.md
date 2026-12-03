# SSH agent

UwULock keeps SSH keys: Bitwarden's SSH key items (type 5, any Vaultwarden or
Bitwarden) and UwUSSH's `key` records in the suite vault (UwULock Server). Its
own **ssh-agent** lets programs _use_ them without copying the private key to
every computer: `ssh`, `scp`, `rsync`, `git` — and Claude Code, which just
runs `ssh` — talk to it through `SSH_AUTH_SOCK`, and every use of a key is
confirmed in UwULock.

```
 claude ─▶ ssh server1 ─▶ $SSH_AUTH_SOCK ─▶ UwULock (Rust)
                                             ├─ vault unlocked? key offered?
                                             ├─ dialog: who asks, which key, which server
                                             └─ signs; the private key never leaves
```

Code: `crates/uwulock-core/src/ssh_agent.rs` (protocol, signing) and
`crates/uwulock-app/src/ssh_agent/` (socket, keys, asking, setup; the desktop app only wraps its commands); the
page's side is `SshAgentRequestDialog` and `SshAgentSettings`.

## Goals and non-goals

- **The private key never leaves Rust.** Not to the web view, not to a file,
  not to the program that asks. The agent hands out signatures only.
- **One yes per use**, or per short grant the person chose. A locked vault
  offers nothing until it is unlocked.
- **Nothing special for Claude.** No MCP server that gives out keys: whatever an
  LLM tool gets ends up in a transcript and at an API. Claude runs `ssh` like
  any other program and is asked about like any other program.
- Computers only (Linux, macOS, Windows). Agent forwarding off by default.
- No `ssh-add`: keys come from the vault only; add, remove, lock and unlock
  messages are refused.

## Which keys

- **Bitwarden SSH key items** (`ItemKind::SshKey`) of the account on screen:
  not in the trash, not archived, not broken, with a private key.
- **UwUSSH's `key` records**, when the account has UwULock Server's suite
  space; the agent loads the space itself if the page hasn't. A key whose
  record has a passphrase secret is opened with it; a key with a passphrase
  that isn't stored can't sign (the dialog doesn't ask for it yet).
- The same key in both places is offered once (the vault's item wins).
- Types: Ed25519, ECDSA P-256/P-384/P-521, RSA (≥ 2048 bits, `rsa-sha2-256`
  or `-512` as the client's flags ask; plain `ssh-rsa`/SHA-1 is refused).
  RSA keys are put together from their numbers by `ssh_agent::rsa_key`:
  `ssh-key` 0.6.7's own conversion passes the prime `p` twice and fails on
  every key.
- **Offered** are all keys, with a switch per key in the settings (kept as
  fingerprints in `ssh-agent.json` on this device, not on the server). Listing
  the public keys needs no yes, as with OpenSSH's agent.

## The protocol

A small codec in **`uwulock-core::ssh_agent`** — framing and parsing without
I/O, so it is tested like the rest of the core and still builds for wasm.

| Message                                | Answer                                              |
| -------------------------------------- | --------------------------------------------------- |
| `REQUEST_IDENTITIES` (11)              | the offered public keys, the item's name as comment |
| `SIGN_REQUEST` (13), flags 2/4 for RSA | ask, then `SIGN_RESPONSE` (14) or `FAILURE` (5)     |
| `EXTENSION` `session-bind@openssh.com` | verified, remembered per connection (at most 16)    |
| anything else (add, remove, lock, …)   | `FAILURE`                                           |

- Frames are at most 256 KiB; a malformed one ends the connection, so does
  10 minutes without a request or 30 s for the rest of a started frame. At
  most 32 connections are served at once, 8 questions wait, 2 of them from
  one process; more are refused.
- **`session-bind`** (OpenSSH ≥ 8.9) says which server a connection is for.
  Its signature over the session id is checked against the host key. A login
  signature on a bound connection must be for the session bound last, as in
  OpenSSH's agent. The host key's fingerprint is looked up in UwUSSH's
  `known_host` records and then its `host` records, so the dialog says
  _server1 (10.0.0.5)_; otherwise "Unbekannter Server" and the fingerprint.
  The host-bound login method carries the host key in the signed data and is
  read the same way.
- A connection with a bind that has `is_forwarding` set comes from another
  machine (`ssh -A`): it gets no keys and no signatures unless forwarding is
  switched on, and then every request is asked, with a warning, never under
  a grant.
- What is signed is read (`Purpose`): a `publickey` login (user, session id,
  host key), an `SSHSIG` signature (`ssh-keygen -Y sign`, `git commit -S`;
  the namespace), or something else the dialog calls "Unbekannter Zweck".

## The transport

| System  | Where                                                             | Who asks                                                     |
| ------- | ----------------------------------------------------------------- | ------------------------------------------------------------ |
| Linux   | `$XDG_RUNTIME_DIR/uwulock/agent.sock` (folder 0700, socket 0600)  | `SO_PEERCRED` uid + pid → `/proc/<pid>/stat`, `cmdline`      |
| macOS   | `agent.sock` in the app's data folder                             | `getpeereid` uid + pid → `proc_pidinfo`, `proc_pidpath`      |
| Windows | `\\.\pipe\uwulock-ssh-agent-<SID>`, DACL for this user's SID only | `GetNamedPipeClientProcessId` → token SID, Toolhelp snapshot |

- A peer of another user is dropped before anything is read: its uid
  (Unix), its process token's SID (Windows; the pipe's DACL already lets only
  this user's SID in, and remote clients are refused). A pipe name someone
  else already holds isn't shared: the agent doesn't start and the settings
  say so.
- Without `$XDG_RUNTIME_DIR` the socket goes into the data folder. A path
  longer than 100 bytes is refused (sun_path); the sandboxed Mac App Store
  build's container path is that long, so there the settings show the problem.
- A socket file left by a crash is removed at start only if nobody answers
  on it; another running UwULock keeps its own.
- Windows: not the default pipe `openssh-ssh-agent` (Windows' own agent
  service). Windows' OpenSSH reads `SSH_AUTH_SOCK` with a pipe name; Git for
  Windows' bundled ssh doesn't speak named pipes.
- The agent runs while UwULock runs. **Its traffic is no activity for
  auto-lock**: only the person's yes in the dialog counts. Otherwise a script
  calling `ssh` every minute would keep the vault open.

## Asking the person

`SshAgentRequestDialog`, built like `PasskeyRequestDialog`
([passkeys.md](passkeys.md#asking-the-person)):

- Large: the server and user (or _Git_ / the namespace), then the sentence,
  then the key's name and fingerprint and who asks.
- **Who asks** is the process chain, e.g. _ssh ← bash ← claude ← konsole_
  (`peer.rs`). Interpreters are named after their script (`node …/claude-code/
cli.js` → `claude`); known apps get a name: Claude Code, VS Code, Cursor,
  Zed, Git, JetBrains IDEs. As with passkeys this is **a hint, not proof**:
  any program of the same user can start `ssh`, and the dialog says so.
- Buttons: _Ablehnen_ (default, focused), _15 Minuten erlauben_, _Einmal
  erlauben_. The yes works only 0.7 s after the dialog appeared. After 120 s
  the request is refused.
- **A grant** covers this key, this target and the same **anchor**, and is
  offered only when all three are firm:
  - the target is a login whose server's host key came from a checked
    `session-bind` (user and host key), or an `SSHSIG` namespace — never a
    login the client only claims a server for, never unreadable data;
  - the anchor is the nearest parent that is a known app (this one Claude
    session; not Git, which lives for one command), else the asking
    process's parent (this one shell), by pid and start time so a reused pid
    doesn't inherit it — never the asking process itself, never a
    session-wide process (`systemd`, `launchd`, `explorer.exe`, a desktop
    session, `sshd`, …) or one whose parent is pid 1: orphans are handed to
    such processes, so a stranger could get the same pid and start time;
  - not on Windows at all: any program there can start a process with a
    parent of its choosing, so the chain can't carry a grant and every
    signature asks.

  No grants for keys whose item asks for the master password again, nor for
  forwarded requests. An answer that arrives after the vault locked counts
  as a no, and a grant can't outlive a lock. Settings → Security lists the
  grants with _Widerrufen_.

- **Locked vault:** a list or sign request waits behind a notice (and brings
  the window up, so any local program can make UwULock ask to unlock) ("… möchte
  einen SSH-Schlüssel von UwULock. Entsperre den Tresor …") with _Ablehnen_,
  up to 120 s. Locking while a question is open declines it.
- Several questions queue; the dialog says how many wait. A login the
  client names a server for without a `session-bind` is marked as the
  client's claim, not a server UwUSSH matched.
- On macOS and Windows a process's arguments aren't read, so an interpreter
  shows under its own name (`node`), and Claude Code running under Node is
  not recognised there.

## Setting it up

Settings → Security → **SSH-Agent** (off by default, computers only):

- the line for a shell, copyable: `export SSH_AUTH_SOCK="…"` (PowerShell:
  `$env:SSH_AUTH_SOCK = "…"`);
- _Für alle Programme_: Linux writes `~/.config/environment.d/50-uwulock-ssh.conf`
  (systemd's user environment, from the next login; a desktop's own keyring
  agent may still set its own value), macOS runs `launchctl setenv` at every
  start, Windows `setx` (removed with `reg delete`);
- _Weitergeleitete Agents (ssh -A)_;
- a switch per key;
- **SSH config from UwUSSH** (UwULock Server only): `~/.ssh/uwulock/config`
  with one `Host` per host record (`HostName`, `Port`, `User` from its
  identity, `IdentityAgent`, and for a key login `IdentityFile` pointing at
  the key's public half in `~/.ssh/uwulock/<alias>.pub` with
  `IdentitiesOnly yes`). Only public data, files 0600, folder 0700, each
  written whole (a new file renamed over the old). Hosts whose address or
  user has characters ssh would read as more than one word are left out.
  _Schreiben und einbinden_ also adds `Match all` and `Include
~/.ssh/uwulock/config` at the **end** of `~/.ssh/config` (where a symlinked
  one really is): ssh takes the first value it finds, so the person's own
  settings stay first, also for a host UwUSSH knows too.

Then, for Claude: "verbinde dich mit server1" → Claude runs `ssh server1` →
UwULock asks → yes → connected.

## Threat model, in short

- Same-user malware can connect to the socket and ask. The dialog is the
  guard; the process names help the person judge but can be faked.
- It can't get the private key, only signatures the person allowed — for the
  server the dialog showed, when the client binds its session — which is the
  point over an unencrypted `~/.ssh/id_ed25519`.
- A 15-minute grant is a real window for that process tree; hence scoped,
  short and revocable.
- Other users and forwarded agents are refused by default.
- Private keys are `Zeroizing`, opened only for one signature in a blocking
  task, and gone with the vault on lock.

## Tests

- `uwulock-core`: framing, parsing, every key type signs and verifies, RSA's
  flags, encrypted keys, session-bind checks, what is signed.
- `ssh_agent::server::tests` (Linux) run the real agent loop against
  OpenSSH: `ssh-add -L` lists the keys, `ssh-add`/`-D` are refused,
  `ssh-keygen -Y sign` signs a Git-namespace file (Ed25519 and RSA) that
  `-Y verify` accepts, a "no" signs nothing, a locked vault offers nothing,
  the socket is 0600 and removed again, and `ssh` logs in to an `sshd`
  started for the test with the server's host key reaching the question.
