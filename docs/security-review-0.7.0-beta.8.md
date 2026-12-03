# Security review, 0.7.0-beta.8 (December 2026)

The review before 0.7.0-beta.8, done on 3 December 2026 over everything new
since `v0.7.0-beta.7`: the SSH agent (`uwulock-core::ssh_agent`,
`crates/uwulock-app/src/ssh_agent/`, the desktop app's command wrappers, the
dialog and settings; [ssh-agent.md](ssh-agent.md)) — nothing else changed on
`main` since that tag. It was done by a separate review pass over the branch
`feat/ssh-agent`, not by the global `security-reviewer`, which wasn't
available in this session. After `main`'s move of the app logic into
`uwulock-app` the agent was ported over unchanged apart from `App`/`Host`
taking the place of Tauri's handle; that port was checked by hand.

Compared with [security-review-2026-09.md](security-review-2026-09.md): its
Medium finding (the Linux updater unpacking into the shared `/tmp`) has a
parallel here, and the agent avoids it: the socket lives in
`$XDG_RUNTIME_DIR` (or the data folder) in a 0700 folder, never in `/tmp`, and
a socket file that answers is never replaced. Nothing else there touches the
agent.

Severity as in 0.4 and 0.5: **High** is a secret leaving the device. **Medium**
needs a hostile party (another user, another program) but is real. **Low** is
defence in depth. **Info** is worth knowing.

No way was found to get a signature without a yes or a matching grant, nor a
private key leaving Rust (keys `Zeroizing`, nothing secret in logs or on the
page).

| ID   | Severity | Finding                                                                                                                                                                                                                             | Status                                                                                                                                                                                                                                                                                  |
| ---- | -------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| S-1  | Medium   | Windows: the pipe had the default DACL (Everyone may read), no client check, and a name made of the user name that another account could take first or that two accounts could share after filtering.                               | **Fixed.** `ssh_agent/pipe.rs`: a protected DACL for this user's SID alone on every instance, the SID in the pipe's name, the client process's token SID checked before anything is read; a name someone else holds makes the start fail (the settings say so) instead of being shared. |
| S-2  | Medium   | A grant's anchor could be a session-wide process (`systemd --user`, a subreaper): a double-forked stranger could get its pid and start time. On Windows a process can pick its parent, so any program could match a granted anchor. | **Fixed.** No anchor (so no grant) on a session-wide process or one whose parent is pid 1, never the asking process itself, not Git. On Windows no grants at all: every signature asks.                                                                                                 |
| S-3  | Low      | A grant could be stored after a lock had already cleared the grants, and so outlive it.                                                                                                                                             | **Fixed.** The lock counter is read when the question goes out; an answer after a lock counts as no, and the grant is only stored while the counter is unchanged (checked under the grants' lock).                                                                                      |
| S-4  | Low      | Grants were offered for logins without a checked `session-bind` (one grant then covered every server for that user name) and for data UwULock can't read; a host key the client only claims was shown as a named server.            | **Fixed.** Grants only for logins whose host key came from a verified bind, and for `SSHSIG` namespaces. A claimed host key names no server; the dialog marks it as the client's claim.                                                                                                 |
| S-5  | Low      | A same-user process could hold every connection slot (no read timeout, the permit awaited outside the stop signal) or fill all 8 questions.                                                                                         | **Fixed.** 10 minutes idle and 30 s per started frame end a connection; the permit is awaited against the stop signal; at most 2 waiting questions per process.                                                                                                                         |
| S-6  | Low      | Windows: after a failed `connect` the accept loop retried the same pipe instance, which can fail forever.                                                                                                                           | **Fixed.** A new instance after every connect, failed or not.                                                                                                                                                                                                                           |
| S-7  | Low      | The generated config was included at the top of `~/.ssh/config`, overriding the person's own settings for a host of the same name; `~/.ssh/config` was truncated and rewritten in place.                                            | **Fixed.** `Match all` + `Include` at the end, so the person's settings come first; every file is written to a new file and renamed over the old one; a symlinked config is written where it really is.                                                                                 |
| S-8  | Info     | The public key offered came from the item's stored public line, not from the private key: with a mismatch the dialog shows one key while another signs.                                                                             | **Fixed.** The public key is taken from the private key (OpenSSH keeps it in clear), the stored line only when the private key can't be read.                                                                                                                                           |
| S-9  | Info     | The design doc promised a `query` extension, an empty list while locked and another pipe name.                                                                                                                                      | **Fixed (doc).** `query` is refused like every unknown extension; a request while locked waits behind the unlock notice and brings the window up; the pipe name is per SID.                                                                                                             |
| S-10 | Info     | On macOS and Windows a process's arguments aren't read: Claude Code running under Node shows as `node`.                                                                                                                             | **Accepted**, documented. On macOS a grant then anchors on Claude's shell; on Windows there are no grants.                                                                                                                                                                              |

Checked and fine: the 256 KiB frame cap; the answer and the timeout racing
for a question; forwarded requests (any forwarding bind marks the whole
connection); reprompt keys (no grant, the master password every time); the
Linux socket folder and its modes; parsing `/proc/<pid>/stat`; escaping of
names in the dialog; quoting in the generated config; the macOS libc calls.

Not run: macOS (no target here; the code was read, not compiled). Windows was
compiled (`cargo xwin check`), not run.
