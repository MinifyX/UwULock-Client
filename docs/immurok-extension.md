# Unlocking the extension with an immurok

Plan, not built yet. The desktop app on Linux unlocks with an
[immurok](https://immurok.com), the fingerprint key over Bluetooth
(`apps/desktop/src-tauri/src/immurok.rs`, the `k1:` copies in
`crates/uwulock-app/src/hello.rs`). The browser extension should too:
a finger on the immurok instead of the master password or the PIN.

```
 popup ─▶ background ─▶ runtime.connectNative("app.uwulock.native")
                          │  (the browser starts it, only for UwULock's extension ids)
                          ▼
                   uwulock-native-host ─▶ /run/immurok/pam.sock ─▶ immurok
                          │                    GET:api:<entry>       finger on the sensor
                          ◀── 32 bytes ────────┘
 background: the user key opens from its sealed copy in storage.local
```

## Goals and non-goals

- **The same idea as on the desktop and the phones.** 32 random bytes kept on
  the immurok, read back only after a finger (the firmware gates the read),
  stretched into the key that seals a copy of the user key. Nothing on disk
  opens the vault without the device.
- **The extension and the app stay apart.** Their own entry on the device,
  their own sealed copy, their own session, as now
  ([extension.md](extension.md): no shared session). The user key never
  travels between them; over the native channel go only the 32 bytes after a
  finger.
- **The desktop app needn't run.** A first idea was to reach the running app
  and let it ask the immurok. That needs the app in the background and a
  channel into it that something must protect (see below). The native host
  can ask the immurok daemon itself, the way the app does.
- Linux first, Chromium browsers and Firefox. Windows and macOS (the desktop
  app and the extension) wait for immurok: see
  [Windows and macOS](#windows-and-macos). Not Safari (the Apple app's own
  extension).
- Not a replacement for the master password: it stays the way in after a
  failure, a new device or a lost immurok.

## Why native messaging, and not a socket to the app

| Way                                      | Who can ask                                                                                                                             | Needs                                                         |
| ---------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------- |
| **Native messaging** (chosen)            | Only the extension ids in the host's manifest: the browser checks them and starts the host itself; web pages and other extensions can't | a host manifest per browser, a fixed Chromium id              |
| WebSocket / HTTP on localhost to the app | Any local process, and any web page that guesses the port (DNS rebinding, `fetch` to `127.0.0.1`)                                       | the app running, a pairing with a key exchange, origin checks |

A local program could also start the host binary itself and ask it. It gains
nothing by that: it could just as well ask the immurok daemon directly, and
either way the finger is needed. The host adds no new way in.

## The host

A small Rust binary, **`uwulock-native-host`** (new crate
`crates/uwulock-native-host`), installed next to the app
(`/usr/lib/uwulock/uwulock-native-host`). Not the desktop binary with a
flag: that one brings Tauri and WebKitGTK and starts slowly; the host should
be a few hundred lines with `std`, `serde_json`, `sha2`, `rand`.

- The immurok part moves out of `apps/desktop/src-tauri/src/immurok.rs` into a
  shared crate (`crates/uwulock-immurok`), used by the app and the host.
- Native messaging framing: 4-byte length (native byte order) + JSON, on
  stdin/stdout; one host process per `connectNative`, it ends when the port
  closes. Messages larger than a few KiB are refused.
- It checks its caller: Chromium passes the origin
  (`chrome-extension://<id>/`) as the first argument, Firefox the manifest
  path and the add-on id. Anything else: exit.
- It never logs the secret; errors go to stderr (the browser's log) without
  values.

### Messages

| Request                               | Answer                                     | Finger    |
| ------------------------------------- | ------------------------------------------ | --------- |
| `{"type":"status"}`                   | `{"available":true\|false,"version":"…"}`  | no        |
| `{"type":"create","entry":"<hex32>"}` | `{"secret":"<base64 32 bytes>"}`           | yes (1–2) |
| `{"type":"open","entry":"<hex32>"}`   | `{"secret":"<base64>"}` or `{"error":"…"}` | yes       |

Errors: `unavailable` (no daemon, no paired device), `cancelled` (no finger
in time, wrong finger), `missing` (the device doesn't know the entry),
`failed` (anything else, with a message). They map onto the extension's
existing failure kinds like the desktop's do.

### The entry on the device

- The extension chooses the entry's id: SHA-256 over `extension`, the
  account id and a random id of this browser profile (made once, in
  `storage.local`), sent as hex. The host turns it into the device's name the
  same way as the desktop (`uwulock-` + 23 hex characters), so the app's and
  the extension's entries never collide, and two browser profiles get two.
- The device holds 50 API entries in all (shared with whatever else the
  person keeps there). Switching off does not delete the entry (that needs a
  finger, see the desktop); switching on again replaces it. The settings say
  where to remove old ones (the immurok app).

## The extension

- `nativeMessaging` as an **optional** permission (Chromium and Firefox both
  allow it there), asked for when the person switches it on. Nobody without
  an immurok gets the extra permission prompt at install.
- **A fixed Chromium id.** The extension is installed from the zip (unpacked)
  and its id comes from its folder, so the host's manifest couldn't name it.
  The Chromium manifest gets a `key` (public key of a key pair kept for
  releases), which fixes the id. Firefox already has `uwulock@minifyx.de`.
- **WASM** (`crates/uwulock-wasm`): `deviceProtect(secret)` → the user key
  sealed under `SymmetricKey::stretch(secret)`, and `unlockWithDevice(email,
kdf, protectedKey, secret, protected)`, next to `pinProtect` /
  `unlockWithPin`. The secret goes in as bytes and is zeroized after.
- **Background** (`src/background/session.ts`): `setDeviceUnlock(on)` and
  `unlockWithDevice()`, kept per account like the PIN
  (`deviceProtected` in the account record in `storage.local`). Unlike a PIN
  that survives a restart, this copy is worth nothing without the device, so
  it works after a browser restart without a warning. No try counter: the
  device counts wrong fingers itself.
- A copy that no longer opens (the entry was replaced or deleted, `missing`)
  is dropped, and the popup says to switch it on again.
- **Popup**: on the lock screen a button "Mit immurok entsperren" when it is
  on and the host answers `available`; in the settings a switch with the
  description and a line on how to install the host when the browser can't
  find it.

## Installing the host

The host's manifest (`app.uwulock.native.json`) names the binary and the
allowed ids, and must lie where each browser looks:

| Browser            | System-wide (package)                      | Per user (fallback)                                                          |
| ------------------ | ------------------------------------------ | ---------------------------------------------------------------------------- |
| Chrome             | `/etc/opt/chrome/native-messaging-hosts/`  | `~/.config/google-chrome/NativeMessagingHosts/`                              |
| Chromium           | `/etc/chromium/native-messaging-hosts/`    | `~/.config/chromium/NativeMessagingHosts/`                                   |
| Brave              | —                                          | `~/.config/BraveSoftware/Brave-Browser/NativeMessagingHosts/`                |
| Edge               | `/etc/opt/edge/native-messaging-hosts/`    | `~/.config/microsoft-edge/NativeMessagingHosts/`                             |
| Vivaldi            | —                                          | `~/.config/vivaldi/NativeMessagingHosts/`                                    |
| Firefox, LibreWolf | `/usr/lib/mozilla/native-messaging-hosts/` | `~/.mozilla/native-messaging-hosts/`, `~/.librewolf/native-messaging-hosts/` |

Chromium-style manifests list `allowed_origins`, Firefox's
`allowed_extensions`: two files.

- **deb, rpm, AUR** (`packaging/aur`, the bundle settings in
  `apps/desktop/src-tauri/tauri.conf.json`): the binary and the system-wide
  manifests.
- **The setup** (`apps/setup`): the same, or the per-user folders when it
  installs without root.
- **The app's settings** offer "Erweiterung verbinden", which writes the
  per-user manifests for browsers the packages don't reach (Brave, Vivaldi)
  and shows which browsers have one.
- Browsers from **Flatpak or Snap** can't start programs outside their
  sandbox. The settings say so; no workaround in the first version.

## Threat model, in short

- **A web page**: can't reach native messaging; the button and the
  permission are the extension's alone.
- **Another extension**: not in `allowed_origins` / `allowed_extensions`,
  the browser refuses.
- **A local program as the same user**: can run the host or talk to the
  immurok daemon anyway; without a finger it gets nothing, and the sealed
  copy in the browser profile opens nothing without the device. What it can
  do is ask at the same moment as the extension and get the secret of a
  finger meant for UwULock. The immurok's own notification names who asks
  (`imk`'s agent prompt does); the host should send a recognisable reason.
  Same as on the desktop, and no worse than a keylogger and the master
  password.
- **A copy of the browser profile**: the sealed copy and the entry's id,
  useless without the device and a finger.
- **A lost immurok**: the finger is the gate, not possession alone; still,
  remove the computer's pairing in the immurok app and switch it off here.
- The host and its manifests are part of the security review before the
  release (`apps/extension/src` messaging and the new crate), as CLAUDE.md
  asks.

## Windows and macOS

The person wants this on every computer, the desktop app and the
extension alike. What immurok's own apps let another program do decides
how far that goes (looked at in immurok/app-win `be40de8` and
immurok/app-macos `fcdd59b`, December 2026):

| What UwULock needs         | Linux (`/run/immurok/pam.sock`) | Windows                                                                                                               | macOS (`~/.immurok/cli.sock`) |
| -------------------------- | ------------------------------- | --------------------------------------------------------------------------------------------------------------------- | ----------------------------- |
| Is a device there          | `STATUS`                        | `STATUS` on `\\.\pipe\immurok` (read-only, open to all)                                                               | `PING`                        |
| Read an entry, with finger | `GET:api:<name>`                | `GET:api:<name>` on `\\.\pipe\immurok-cli` (owner only)                                                               | `GET:api:<name>`              |
| List entries               | `KEY:CACHE:names`               | `LIST:api` on `immurok-cli` (owner only)                                                                              | `LIST:api`                    |
| **Write an entry**         | `KEY:API_IMPORT`                | `KEY:ADDAPI` on `immurok` — **only for signed programs in immurok's install folder** (`CALLER_NOT_TRUSTED` otherwise) | **none**                      |
| Delete an entry            | `KEY:DELETE`                    | same as writing                                                                                                       | none                          |

So on Windows and macOS UwULock can read its entry but can't make it. The
read path alone is enough for unlocking; switching it on is the problem.

- **Ask immurok** (the way this plan wants): a write command for API entries
  for the logged-in owner, gated by a finger like the read — `KEY:ADDAPI` on
  `immurok-cli` (Windows), a `PUT` on `cli.sock` (macOS). Linux already
  allows exactly that, so the threat model is theirs already. Issues on
  immurok/app-win and immurok/app-macos, with this table.
- **A way round, until then**: UwULock makes the 32 random bytes and the
  person adds the entry in the immurok app by hand (name and value shown in
  UwULock, the value copied once, the clipboard cleared after 30 seconds,
  as UwULock does with passwords). It works, but the secret goes through
  the clipboard and the screen once; clipboard managers keep it. Only as an
  explicit "advanced" choice, if at all.
- **Windows**: the desktop app has Windows Hello already. The immurok would
  be a second choice in the settings, not a replacement. The code is the
  Linux code with a named pipe (`windows` crate, already a dependency)
  instead of a Unix socket. The native host for the extension registers in
  the registry (`HKCU\Software\Google\Chrome\NativeMessagingHosts\…`,
  `…\Mozilla\NativeMessagingHosts\…`, the same per Chromium browser) instead
  of manifest folders; the setup writes those keys.
- **macOS**: UwULock is the native app there (`apps/apple`). The Mac App
  Store build runs in the sandbox and can't open `~/.immurok/cli.sock` at
  all; only the Developer ID build (DMG, Sparkle) could, in Swift (or
  through `uwulock-ffi`), as a third kind next to Touch ID (`t1:`). The
  extension there is Safari's, out of scope here; Chrome and Firefox on a
  Mac would need the native host built and signed for macOS.
- Nothing of this can be tried here: no Windows machine and no Mac with an
  immurok. Building blind is possible for Windows (it compiles in CI);
  trying it needs one with the device.

## Steps

1. `crates/uwulock-immurok`: move the protocol out of the desktop app, its
   tests with it; the desktop uses the crate. Nothing changes for the person.
2. `crates/uwulock-native-host`: framing, caller check, the three messages;
   tests for framing and refused callers; the hardware test like the
   desktop's (`#[ignore]`).
3. WASM: `deviceProtect`, `unlockWithDevice`, tests next to the PIN's.
4. Extension: optional `nativeMessaging`, the Chromium `key`, background,
   popup, German and English, vitest for the background's paths with a fake
   native port.
5. Packaging: deb/rpm/AUR/setup install the host and the manifests; the
   app's "Erweiterung verbinden".
6. Try it in Chrome, Brave and Firefox with the device; e2e only with a fake
   host (the Docker browsers have no immurok).
7. Docs (extension.md, install.md, PRIVACY.md: nothing leaves the computer),
   security review, release notes.
8. Windows and macOS: open the issues at immurok for a write command; once
   there, the desktop app on Windows (named pipe, a choice next to Windows
   Hello), the host on Windows (registry), the Mac's DMG build (Swift).

## Open questions

- The Chromium `key`: one key pair for all releases, kept where the updater
  key is. Changing it later changes the id and breaks every host manifest.
- Does the immurok's notification show which program asks for an API value,
  or only that one is asked for? If only the latter, ask immurok for a
  reason field in `GET:api` (the agent approval already has one).
- Should the app's settings list and delete UwULock's old entries on the
  device (one finger), instead of sending people to the immurok app?
