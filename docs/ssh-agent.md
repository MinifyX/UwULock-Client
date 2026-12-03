# SSH agent (plan)

Status: plan, nothing built yet.

UwULock already keeps SSH keys: Bitwarden's SSH key items (type 5, any
Vaultwarden or Bitwarden) and UwUSSH's `key` records in the suite vault
(UwULock Server). What's missing is a way to _use_ them without copying the
private key to every computer. The plan: UwULock runs an **ssh-agent** of its
own. `ssh`, `scp`, `rsync`, `git` — and Claude Code, which just runs `ssh` —
talk to it through `SSH_AUTH_SOCK`, and every use of a key is confirmed in
UwULock.

```
 claude ─▶ ssh server1 ─▶ $SSH_AUTH_SOCK ─▶ UwULock (Rust)
                                             ├─ vault unlocked? key offered?
                                             ├─ dialog: who asks, which key, which host
                                             └─ signs; the private key never leaves
```

## Goals and non-goals

- **The private key never leaves Rust.** Not to the web view, not to a file,
  not to the program that asks. The agent hands out signatures only.
- **One yes per use**, or per short grant the person chose. A locked vault
  answers nothing.
- **Nothing special for Claude.** No MCP server that gives out keys: whatever an
  LLM tool gets ends up in a transcript and at an API. Claude runs `ssh` like
  any other program and is asked about like any other program.
- Not on phones (no ssh client to serve). Agent forwarding off by default.
- No `ssh-add`: keys come from the vault only; add, remove, lock and unlock
  messages are refused.

## Which keys

- **Bitwarden SSH key items** (`ItemKind::SshKey`, `vault::SshKey`): every
  account, every server.
- **Suite `key` records** (`uwulock_core::suite::openssh`): when the account
  has UwULock Server's suite space. A key with a passphrase in its record is
  opened with it; one without a stored passphrase is skipped in the first
  version (the dialog could ask later).
- Supported types: Ed25519, RSA (`rsa-sha2-256`/`-512` signatures, never
  SHA-1), ECDSA P-256/P-384. `ssh-key` needs the `rsa`, `p256`, `p384`
  features in `uwulock-core`.
- **Which ones are offered:** all of the open account's keys, with a switch
  per key (_Im SSH-Agent anbieten_) kept in this device's settings, not on the
  server. A key in the trash or archived is never offered. Listing (the public
  keys) needs no yes, as with OpenSSH's agent; while locked the list is empty.

Open question: all keys by default, or none until switched on? Proposal: all,
since the dialog guards every signature anyway.

## The protocol

A small codec in **`uwulock-core::ssh_agent`** — pure framing and parsing, no
I/O, so it is tested like the rest of the core and still builds for wasm (CI's
check). No `ssh-agent-lib`: the subset is small (~300 lines) and a crate that
brings its own tokio transport doesn't fit the split.

| Message                                | Answer                                                   |
| -------------------------------------- | -------------------------------------------------------- |
| `REQUEST_IDENTITIES` (11)              | offered public keys with the item's name as comment      |
| `SIGN_REQUEST` (13), flags 2/4 for RSA | ask, then `SIGN_RESPONSE` (14) or `FAILURE` (5)          |
| `EXTENSION` `session-bind@openssh.com` | remember the host key and forwarding flag per connection |
| `EXTENSION` `query`                    | lists `session-bind@openssh.com`                         |
| anything else (add, remove, lock, …)   | `FAILURE`                                                |

- Frames capped at 256 KiB, one connection handled at a time per client, at
  most 8 pending requests overall; more are refused.
- `session-bind` (OpenSSH ≥ 8.9) tells which server the signature is for. Its
  host key is matched against the suite's `known_host` and host records, so the
  dialog can say _server1 (10.0.0.5)_ instead of a fingerprint. Without a
  match: "unbekannter Server" + host key fingerprint.
- `session-bind` with `is_forwarding = 1` (a request coming from a forwarded
  agent on another machine) is refused unless forwarding is switched on, and
  then always asked with a warning.
- A sign request whose data starts with `SSHSIG` is a file/commit signature
  (`ssh-keygen -Y sign`, `git commit -S`); the dialog says _Git-Commit
  signieren_ / _Datei signieren_ with the namespace instead of a server.
- Tests: golden frames recorded from OpenSSH's `ssh-add -L`/`-T`, signatures
  checked with `ssh-keygen -Y verify` values made in a script, like the
  Python vectors elsewhere in `tests/integration`.

## The transport (desktop app, `src-tauri/src/ssh_agent/`)

| System  | Where                                                                         | Who asks                                         |
| ------- | ----------------------------------------------------------------------------- | ------------------------------------------------ |
| Linux   | `$XDG_RUNTIME_DIR/uwulock/agent.sock`, folder 0700, socket 0600               | `SO_PEERCRED` → pid → `/proc/<pid>/exe`, parents |
| macOS   | `~/Library/Application Support/UwULock/agent.sock` (sandbox: group container) | `LOCAL_PEERPID`, `proc_pidpath`                  |
| Windows | `\\.\pipe\uwulock-ssh-agent`, ACL for the user's SID only                     | `GetNamedPipeClientProcessId`                    |

- A peer of another uid is dropped before anything is read.
- Windows: not the default pipe `openssh-ssh-agent` (that's Windows' own
  agent service); the person sets `SSH_AUTH_SOCK` or `IdentityAgent`. Git for
  Windows' bundled ssh can't use named pipes; settings say so.
- The agent runs while UwULock runs (tray). A stale socket file from a crash
  is removed at start only if nobody answers on it.
- **Agent traffic does not count as activity for auto-lock** (`touch()` in
  `vault.rs` is never called from here); only the person's clicks in the
  dialog do. Otherwise a script calling `ssh` every minute would keep the
  vault open forever.

## Asking the person

`SshSignRequestDialog`, built like `PasskeyRequestDialog`
([passkeys.md](passkeys.md#asking-the-person)):

- Large: the server (or _Git-Commit signieren_), then the key's name and
  fingerprint, then who asks.
- **Who asks** is the process chain, e.g. _ssh ← claude ← bash ← konsole_.
  Known parents get a name: `claude` → _Claude Code_, `git`, `code` → _VS
  Code_. As with passkeys this is **a hint, not proof** ("ein Hinweis, kein
  Beweis"): any program of the same user can start `ssh`.
- Buttons: _Ablehnen_ (default), _Einmal erlauben_, _15 Minuten erlauben_.
  A grant is for this key **and** this server **and** the same top parent
  (pid + start time, e.g. this one Claude session) — not for every program.
  Locking drops all grants.
- Yes works only 0.7 s after the dialog appeared (stray Enter). 120 s
  timeout, then `FAILURE`.
- Locked vault: the request waits in a notice over the lock screen; unlocking
  shows the dialog. Locking while a dialog is open refuses it.
- Settings → Security → _SSH-Agent_ lists the active grants with _Widerrufen_.

## Setting it up

Settings → Security → **SSH-Agent** (off by default):

- the socket path and the line for the shell
  (`export SSH_AUTH_SOCK=…`), copyable;
- _Für alle Programme setzen_: on Linux writes
  `~/.config/environment.d/50-uwulock-ssh.conf` (systemd user session; new
  logins), on macOS a LaunchAgent that runs `launchctl setenv`; removed when
  switched off;
- **optional ssh config from the suite's hosts** (UwULock Server only):
  `~/.ssh/config.d/uwulock` with one `Host` per host record (`HostName`,
  `User`, `Port`, `IdentityAgent`, `IdentityFile` pointing at the key's
  `.pub` in `~/.ssh/uwulock/`, `IdentitiesOnly yes`) plus an `Include` line the
  person adds once. Only public data. Then `ssh server1` — from Claude too —
  just works, with the right key and no guessing.

For Claude nothing else is needed: "verbinde dich mit server1" → Claude runs
`ssh server1` → UwULock asks → yes → connected.

## Threat model, in short

- Same-user malware can connect to the socket and ask. The dialog is the
  guard; the process names help the person judge but can be faked.
- It can't get the private key, only signatures the person allowed, for the
  server the dialog showed (session-bind) — that's the point over an
  unencrypted `~/.ssh/id_ed25519`.
- A 15-minute grant is a real window for that process tree; hence scoped and
  short, and revocable.
- Other users and other machines (forwarding) are refused by default.
- Keys are `Zeroizing`, signed in a blocking task, dropped with the vault on
  lock.

## Steps

1. **Core:** `uwulock-core::ssh_agent` codec, signing for all four key types
   with `ssh-key`, tests against OpenSSH-made vectors.
2. **Linux first:** socket, peer check, agent loop (tokio), Bitwarden SSH key
   items, dialog, settings switch, shell line. Try with `ssh-add -L`, `ssh`,
   `git commit -S`, and Claude Code. e2e: Docker with an `sshd`.
3. **session-bind:** server names from the suite, forwarding refused, SSHSIG
   label, grants with revoke.
4. **Suite keys** and the generated ssh config; `environment.d`.
5. **macOS and Windows** transports.
6. **Security review** (`security-reviewer`, `docs/security-review-<version>.md`),
   `uwu-extras.md`/`architecture.md` updated, release notes (de/en).
