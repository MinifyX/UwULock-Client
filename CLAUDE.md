# UwULock-Client

Passwortmanager der UwUSuite (Tauri 2): Client für Vaultwarden/Bitwarden, v0.7.0-beta.16. Allgemeine Befehle/CI-Regeln siehe `~/Projects/CLAUDE.md`.

## Layout

- `crates/uwulock-bitwarden`: Protokoll + Krypto (Bitwarden-kompatibel)
- `crates/uwulock-core`: gemeinsame Kernlogik
- `crates/uwulock-authenticator`: Passkeys; `crates/uwulock-uhid-broker`: UHID-Broker
- `crates/uwulock-wasm`: Krypto für die Browser-Extension (wasm-bindgen)
- `crates/uwulock-app`: App-Logik ohne Tauri; `crates/uwulock-ffi`: UniFFI für Swift (`scripts/apple-xcframework.sh`)
- `crates/tauri-plugin-uwulock-mobile`: Mobile-Plugin (Android)
- `apps/desktop` (React/Vite + `src-tauri`, Windows/Linux/Android), `apps/setup` (Installer-UI + `src-tauri`; auf dem Mac nur noch das Migrations-Setup), `apps/extension` (Browser-Extension)
- `apps/apple`: native App für iOS/macOS (SwiftUI, XcodeGen `project.yml`, Sparkle im Direct-Build); Plan `docs/native-apple-plan.md`
- `scripts/`: Release-, Signier-, Mobile- und Smoke-Skripte (Apple: `apple-build.sh`, `apple-release.sh`, `sparkle.mjs`, `asc.mjs`); `packaging/aur`, `brand/`

## Befehle

- Repo-Lint: `pnpm lint` (`prettier --check .` + `node scripts/check-i18n.mjs`; i18n-Check ist billig und läuft einzeln)
- Desktop-Tests: `pnpm --filter @uwulock/desktop test` (`node --test`); Extension: `pnpm --filter @uwulock/extension test` (vitest)
- Extension-WASM: `node apps/extension/scripts/build-wasm.mjs` (braucht Target `wasm32-unknown-unknown` + passendes wasm-bindgen), `build:all` baut WASM + Extension
- e2e-Skripte: `apps/desktop/e2e`, `apps/extension/e2e` (Browser nur per Docker, siehe `~/Projects/CLAUDE.md`)
- Dev-UIs: `.claude/launch.json` (`uwulock-desktop-ui` Port 1420, `uwulock-setup-ui` Port 1430)

## Fallen

- Nie von Hand bearbeiten: `Cargo.lock`, `pnpm-lock.yaml`, `apps/*/src-tauri/gen/schemas/`, `apps/*/src-tauri/gen/apple/` (gitignored, generiert)
- `@uwusuite/design` kommt als Release-Tarball-URL (aktuell 2.12.1 in den `package.json` von desktop, setup, extension; Nyu-Posen per `loadNyuPoses('/nyu/')` + nyu-assets mit `require: true` in den Workflows, kein Token); UI-Änderungen zuerst in UwUSuite-Design
- Lokale Builds (`pnpm build:setup`, `pnpm release --build-windows`) haben nur Nyu, wenn `apps/desktop/public/nyu` und `apps/setup/public/nyu` gefüllt sind (Posen aus MinifyX/Nyu/assets kopieren); sonst warnt `build-setup.mjs` und das Setup zeigt keine Nyu
- Versionen müssen synchron sein: `Cargo.toml` (Workspace), `tauri.conf.json` von `apps/desktop` und `apps/setup`, alle `package.json`

## Plan/Stand

- Einstieg: `KONZEPT.md`, `docs/roadmap.md`, `docs/architecture.md`; weitere Doku in `docs/` (passkeys, extension, mobile, install …)
- Release-Notes: `release-notes/<version>.json` (`de`/`en`), Format in `release-notes/README.md`

## Release

- Version überall setzen, `release-notes/<version>.json` anlegen, committen, Tag `v<version>` pushen: `.github/workflows/installers.yml` baut Windows/Linux-Setups unsigniert, `android.yml` die APK. Apple baut auf dem eigenen Mac; ist keiner da, von Hand bei GitHub: `gh workflow run apple.yml --ref v<version>` (IPA, DMG, TestFlight; `--ref main` = Probelauf), danach `pnpm release --apple-from-ci`
- Danach `pnpm release` (`scripts/release.mjs`) auf dem Mac: baut dort zuerst IPA, DMG und die TestFlight-Builds (`scripts/apple-release.sh all`, einzeln `pnpm release:apple`, Probelauf mit `--try`; braucht Rust, `ASC_KEY_PATH`, `ASC_ISSUER_ID`), holt die CI-Artefakte, signiert den Tauri-Updater lokal (Schlüssel via `TAURI_SIGNING_PRIVATE_KEY*` oder `UWULOCK_UPDATE_KEY_DIR`) und das DMG für Sparkle (Schlüssel im Login-Schlüsselbund, Konto `app.uwulock`; `docs/app-store.md`), schreibt `stable.json`/`beta.json` + `appcast-*.xml`, veröffentlicht. Braucht sauberen Tree, gepushten Tag, `gh`

## Security

- Kritische Pfade: `crates/uwulock-bitwarden` (Protokoll/Krypto), `crates/uwulock-core`, `crates/uwulock-authenticator` (Passkeys), `crates/uwulock-uhid-broker`, `crates/uwulock-wasm`, Extension-Messaging in `apps/extension/src`
- Vor jedem Feature-Release den globalen Subagent `security-reviewer` über den Bereich seit dem letzten Tag laufen lassen; Ergebnis nach `docs/security-review-<version>.md` (Schema der vorhandenen: `security-review-0.5.md`; Befunde aus `security-review-2026-09.md` abgleichen)
