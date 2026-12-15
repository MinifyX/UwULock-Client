# Security review, 0.7.0-beta.13 (December 2026)

The review before 0.7.0-beta.13, done on 15 December 2026 over branch `feat/totp-qr`
(everything since `origin/main`): setting up two-step login from a QR code on the phone. New
are the parser for scanned text (`crates/uwulock-core/src/otp_scan.rs`: `otpauth://` and Google
Authenticator's export `otpauth-migration://`, with its own protobuf reader), QR codes in a
picture (`crates/uwulock-app/src/qr_image.rs`, feature `qr-image`, `image` + `rqrr`), the
Android camera (`tauri-plugin-barcode-scanner`) with its page (`apps/desktop/src/mobile/qrScan.tsx`),
and the iOS scanner (`apps/apple/UwULock/Features/OtpScan`, VisionKit + Vision). Severity as in
0.4 and 0.5.

## Fixed

| Finding  | Where                                                  | Cause                                                                                                                                                                                                                                                    | Fix                                                                                                                                                               |
| -------- | ------------------------------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Low**  | `otp_scan::read_parameters` (key built from an export) | The `Zeroizing<String>` for the new `otpauth://` key was sized without the `issuer` parameter, which repeats the percent-encoded issuer. A long issuer made the string grow while the secret was already in it; the old buffer was freed without wiping. | Capacity covers every part up front (fixed parts, issuer twice, base32 of the secret). Test `the_key_is_built_without_growing` checks the capacity never changed. |
| **Low**  | `qr_image::decode` (picture from the gallery, Android) | Decoding was allowed 512 MiB; on a phone that can end the app by memory pressure. A picture over the limits was reported as "can't be read".                                                                                                             | 256 MiB (a 50-megapixel photo still fits); a limit error is `too-large`, which the page already words as "Das Bild ist zu groß."                                  |
| **Low**  | `decodeQrImage` (`apps/desktop/src/lib/api.ts`)        | The whole file was read into the page and copied over IPC before Rust's 30 MB check, so a huge file from the picker sat in the WebView's memory twice.                                                                                                   | The page refuses files over 30 MB by their size, before reading them (`too-large`).                                                                               |
| **Info** | test `no_code_and_no_picture` (`qr_image`)             | The "huge PNG header" case changed width and height but not the chunk's CRC, so it failed as a broken file and never reached the size limits it meant to test.                                                                                           | The test writes the IHDR CRC and expects `too-large`.                                                                                                             |

## Holds

- **Parser of scanned text** (`otp_scan`): input over 16 KiB is refused before anything else;
  the base64 and protobuf work on at most that. Varints stop after 10 bytes, lengths are
  checked against what is left (`take`), unknown wire types (groups) end the message, slicing
  is only through `get`/`split_at` after a length check. No arithmetic that can overflow
  (shifts stay below 64). Every key is checked with `Totp::parse` before it is returned;
  HOTP, MD5, unknown enums and empty secrets are counted in `skipped`. Tests cover every
  truncation of a real export, endless varints, a length past the end, a group, bad base64.
- **Secrets**: `ScannedAccount` has no `Debug`; the key, the decoded export and the base64
  text are `Zeroizing`. Nothing in the new code logs; error messages (`not-otp`, `too-large`,
  `invalid`) never carry the scanned text. Nothing reaches the clipboard. The dev mock only
  logs commands it has no answer for, and `scan_otp` has one.
- **Pictures**: file size (30 MB), width and height (16000 px each) and allocation are
  limited before pixels are decoded; anything over 2048 px is scaled down before the QR search.
  Decoding runs on a blocking thread, not the IPC one. A short local fuzz run (3000 noisy and
  bit-flipped QR pictures through `rqrr`'s grid detection and decoding, overflow checks on)
  found no panic.
- **Permissions**: the barcode plugin is a dependency only for `target_os = "android"`, and the
  capability `mobile.json` (platform `android`) grants exactly scan, cancel, check and request
  permission; its vibration and app-settings commands are not granted. The desktop capabilities
  are unchanged. Android's camera stays optional (`uses-feature … required="false"`,
  `tools:node="replace"`), so phones without one still install the app. iOS asks for the camera
  only in the iPhone/iPad build (`NSCameraUsageDescription[sdk=iphone*]`); the Mac build has no
  scanner code (`#if os(iOS)`).
- **Transparent page while scanning** (Android): the `data-qr-scanning` marker is set by an
  effect only while `scanning` is true and removed by its cleanup, so it goes on success,
  cancel, back button, error (`catch` sets `scanning` false) and when the sheet unmounts (which
  also cancels the camera). A scan cancelled earlier can't deliver later (attempt counter).
- **New logins from an export** go through the existing import (`importCollected`, Android)
  or `saveItem` one by one (iOS), only after the list was shown and confirmed.
- **iOS without the Rust core**: `scanOtp` goes through `Core.call` like every other command,
  so the core-less build compiles and fails the call the same way. The fixture backend has a
  stub. The Swift was read against the SDK and the existing code (APIs used:
  `DataScannerViewController` + delegate `dataScanner(_:didAdd:allItems:)`,
  `VNDetectBarcodesRequest`/`VNImageRequestHandler(data:options:)`,
  `PhotosPickerItem.loadTransferable(type:)`, `AVCaptureDevice.requestAccess(for:)`, the
  UwUDesign helpers and icons `.qrCode`/`.image`); every new `vt(…)` key, the interpolated ones
  as `%lld`, is in `Vault.xcstrings` with `de` and `en`.

## Open

- `url::Url` keeps its own copy of a scanned `otpauth://` text while it is parsed, and the
  text arrives as a plain `String` over IPC/FFI; neither is wiped. The same holds for the
  existing TOTP field and is accepted.
- Release builds use `panic = "abort"`: a panic inside `image` or `rqrr` on a crafted picture
  would end the app instead of failing the command. Nothing was found (see above), but the two
  crates are outside our control; a proper fuzz target would settle it.
- Swift can't be built here: CI (`apple.yml`) compiles it on the PR. `VNDetectBarcodesRequest`
  may be marked deprecated in the iOS 27 SDK (a warning; warnings don't fail the build).
- Not tried on a device: Android camera, permission flow and transparent page; iOS camera,
  permission prompt and photo picker from the editor sheet.
- HEIC photos are not read on Android (`image` has no HEIC); screenshots and JPEGs are.
