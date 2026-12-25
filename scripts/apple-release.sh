#!/usr/bin/env bash
# The native Apple app's release builds (apps/apple), on our own Mac: `all` does the whole
# release, `pnpm release` runs it. Three products from one Xcode project:
#
#   ios     the iPhone/iPad app (app.uwulock): App Store signed .ipa -> TestFlight
#   mas     the Mac App Store app (app.uwulock): signed installer .pkg -> TestFlight
#   direct  the disk image (app.uwulock.desktop): Developer ID, hardened runtime, notarized and
#           stapled, universal (Apple silicon + Intel), updates itself with Sparkle
#
# Building and signing are two steps: `archive` builds unsigned, then ad-hoc signs with the team's
# entitlements in place; `export` signs for real (Xcode's exportArchive with the certificates in
# the login keychain and the profiles). docs/app-store.md.
#
#   scripts/apple-release.sh all [--no-store] [--try]
#       Everything for the version in tauri.conf.json, from a clean tree with its tag v<version>
#       checked out: the Rust core, the three archives, the sideload .ipa, the signed disk image,
#       and last the uploads to TestFlight. Leaves UwULock-ios.ipa, UwULock-macos-universal.dmg
#       and UwULock-macos.json in target/apple-release/<commit>/files, where `pnpm release` takes
#       them. Started again, it goes on where it stopped and uploads nothing twice.
#       Needs Xcode 27, Rust (rustup), node, gh (the Safari extension comes from the tag's
#       installers.yml run) and for TestFlight:
#         - "Apple Distribution" and the Mac installer certificate in the login keychain
#         - ASC_KEY_PATH, the App Store Connect key (AuthKey_<key id>.p8), and its issuer ID in
#           ASC_ISSUER_ID or in ISSUER.txt next to the key
#       With a "Developer ID Application" certificate in the keychain as well, the disk image is
#       signed with it and notarized; without, it is ad-hoc signed.
#       --no-store: without TestFlight. --try: a trial of any commit, no tag needed: no uploads,
#       no Developer ID, no Safari extension.
#   scripts/apple-release.sh archive <ios|mas|direct> <out.xcarchive>
#       xcodegen + xcodebuild archive. UWULOCK_VERSION (the release, "0.8.0-beta.1"),
#       BUILD_NUMBER (CFBundleVersion, grows with every build). Xcode builds unsigned (it won't
#       sign for a team without a profile); APPLE_TEAM_ID set: every bundle is then ad-hoc signed
#       with its entitlements, $(TeamIdentifierPrefix) filled in, which exportArchive carries
#       over, ready for `export`; unset: left unsigned (only for `ipa`).
#       The store builds get the version without its "-beta.1" (App Store Connect takes numbers
#       only), the disk image the full one. The Rust core comes from
#       scripts/apple-xcframework.sh (universal for the Mac), or as it is with UWULOCK_FFI_PREBUILT=1.
#   scripts/apple-release.sh ipa <ios.xcarchive> <out.ipa>
#       The app from an (unsigned) iOS archive as an .ipa, for sideloading (AltStore, Sideloadly).
#   scripts/apple-release.sh export <archive> <ios|mas|direct> <profiles folder> <out folder>
#       Signs the archive: the profiles (node scripts/asc.mjs profiles <ios|macos|direct> …)
#       installed, ExportOptions.plist written, xcodebuild -exportArchive. Leaves UwULock.ipa,
#       UwULock.pkg or UwULock.app in <out folder>. Needs APPLE_TEAM_ID and the certificates in
#       the login keychain.
#   scripts/apple-release.sh notarize <UwULock.app|file.dmg>
#       Notarizes with the App Store Connect key (ASC_KEY_PATH, ASC_KEY_ID, ASC_ISSUER_ID) and
#       staples the ticket. UWULOCK_SKIP_NOTARIZE=1 skips it (a dry run).
#   scripts/apple-release.sh adhoc <UwULock.app>
#       The disk image's fallback without a Developer ID: signs the app ad-hoc again, without the
#       entitlements only a provisioning profile allows (Keychain groups, App Group, AutoFill), so
#       it starts. It then runs without AutoFill and the shared Keychain.
#   scripts/apple-release.sh dmg <UwULock.app> <out.dmg>
#       The disk image: the app and a link to /Applications. Signed with APPLE_SIGNING_IDENTITY
#       when set (the Developer ID), else left unsigned.
#   scripts/apple-release.sh upload <file.ipa|file.pkg> <ios|macos>
#       Uploads to App Store Connect; TestFlight has it once Apple has processed it.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
apple="$root/apps/apple"
derived="${UWULOCK_DERIVED_DATA:-$apple/build/DerivedData}"

die() { echo "✗ $*" >&2; exit 1; }
# Apple silicon and Intel. (Xcode 27's `lipo -verify_arch` takes one architecture at a time.)
universal() {
  local archs
  archs=" $(lipo -archs "$1") "
  [[ "$archs" == *" arm64 "* && "$archs" == *" x86_64 "* ]] || die "$1 isn't universal:$archs"
}

# Scheme, configuration, destination and the app's bundle identifier per product.
product() {
  case "$1" in
    ios) scheme=UwULock config=Release destination="generic/platform=iOS" bundle=app.uwulock ;;
    mas) scheme=UwULock config=Release destination="generic/platform=macOS" bundle=app.uwulock ;;
    direct) scheme="UwULock Direct" config=Release-Direct destination="generic/platform=macOS" bundle=app.uwulock.desktop ;;
    *) die "product: ios, mas or direct, not '$1'" ;;
  esac
}

# --- profiles and ExportOptions --------------------------------------------------------------

# Installs every profile in <folder> where Xcode looks and prints "<bundle id> <uuid>" per profile.
install_profiles() {
  local folder="$1" file plist uuid id team
  local dirs=("$HOME/Library/MobileDevice/Provisioning Profiles" "$HOME/Library/Developer/Xcode/UserData/Provisioning Profiles")
  mkdir -p "${dirs[@]}"
  plist="$(mktemp)"
  for file in "$folder"/*.mobileprovision "$folder"/*.provisionprofile; do
    [ -f "$file" ] || continue
    security cms -D -i "$file" >"$plist"
    uuid="$(/usr/libexec/PlistBuddy -c 'Print :UUID' "$plist")"
    team="$(/usr/libexec/PlistBuddy -c 'Print :TeamIdentifier:0' "$plist")"
    # application-identifier (iOS) or com.apple.application-identifier (macOS): <team>.<bundle id>
    id="$(/usr/libexec/PlistBuddy -c 'Print :Entitlements:application-identifier' "$plist" 2>/dev/null ||
      /usr/libexec/PlistBuddy -c 'Print :Entitlements:com.apple.application-identifier' "$plist")"
    id="${id#"$team".}"
    for dir in "${dirs[@]}"; do cp "$file" "$dir/$uuid.${file##*.}"; done
    echo "$id $uuid"
  done
  rm -f "$plist"
}

export_options() { # <product> <profiles folder> <plist>
  local kind="$1" folder="$2" out="$3" method certificate installer="" id uuid
  local team="${APPLE_TEAM_ID:?APPLE_TEAM_ID is not set}"
  case "$kind" in
    ios) method=app-store-connect certificate="${APPLE_SIGNING_IDENTITY:-Apple Distribution}" ;;
    mas)
      method=app-store-connect certificate="${APPLE_SIGNING_IDENTITY:-Apple Distribution}"
      installer="${APPLE_INSTALLER_IDENTITY:-3rd Party Mac Developer Installer}"
      ;;
    direct) method=developer-id certificate="${APPLE_SIGNING_IDENTITY:-Developer ID Application}" ;;
  esac
  {
    echo '<?xml version="1.0" encoding="UTF-8"?>'
    echo '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">'
    echo '<plist version="1.0"><dict>'
    echo "<key>method</key><string>$method</string>"
    echo "<key>teamID</key><string>$team</string>"
    echo '<key>signingStyle</key><string>manual</string>'
    echo "<key>signingCertificate</key><string>$certificate</string>"
    [ -z "$installer" ] || echo "<key>installerSigningCertificate</key><string>$installer</string>"
    echo '<key>destination</key><string>export</string>'
    echo '<key>uploadSymbols</key><true/>'
    echo '<key>manageAppVersionAndBuildNumber</key><false/>'
    echo '<key>provisioningProfiles</key><dict>'
    while read -r id uuid; do
      echo "<key>$id</key><string>$uuid</string>"
    done < <(install_profiles "$folder")
    echo '</dict>'
    echo '</dict></plist>'
  } >"$out"
  plutil -lint "$out" >/dev/null
  plutil -p "$out"
}

# --- commands --------------------------------------------------------------------------------

cmd_archive() {
  local kind="${1:?product}" out="${2:?out.xcarchive}" version marketing log
  product "$kind"
  version="${UWULOCK_VERSION:?UWULOCK_VERSION is not set}"
  marketing="$version"
  [ "$kind" = direct ] || marketing="${version%%-*}"
  : "${BUILD_NUMBER:?BUILD_NUMBER is not set}"
  command -v xcodegen >/dev/null || die "xcodegen is missing: brew install xcodegen"

  if [ "${UWULOCK_FFI_PREBUILT:-}" != 1 ]; then
    if [ "$kind" = ios ]; then "$root/scripts/apple-xcframework.sh"; else "$root/scripts/apple-xcframework.sh" --universal; fi
  fi
  [ -d "$apple/Frameworks/UwuLockFFI.xcframework" ] && [ -d "$apple/Generated" ] || die "no Rust core in apps/apple/Frameworks"
  export UWULOCK_RUST_CORE=YES
  xcodegen generate --spec "$apple/project.yml" --project "$apple" --quiet

  # Unsigned: Xcode won't sign the targets with AutoFill, App Group and Keychain groups without
  # their profiles, which only `export` installs. `entitle` signs them ad-hoc afterwards.
  local signing=(CODE_SIGNING_ALLOWED=NO)
  # Xcode fills the prefixes only when it signs; the Info.plist Keychain group and the Mac's App
  # Group need them (without, AppleHost takes the build for an unsigned one).
  [ -z "${APPLE_TEAM_ID:-}" ] || signing+=(DEVELOPMENT_TEAM="$APPLE_TEAM_ID"
    AppIdentifierPrefix="$APPLE_TEAM_ID." TeamIdentifierPrefix="$APPLE_TEAM_ID.")
  local archs=()
  [ "$kind" = ios ] || archs=(ARCHS="arm64 x86_64" ONLY_ACTIVE_ARCH=NO)

  echo "--- archive $kind: $scheme ($config) $marketing ($BUILD_NUMBER)${APPLE_TEAM_ID:+, team $APPLE_TEAM_ID}"
  rm -rf "$out"
  log="$(mktemp)"
  if ! xcodebuild -project "$apple/UwULock.xcodeproj" -scheme "$scheme" -configuration "$config" \
    -destination "$destination" -derivedDataPath "$derived" -archivePath "$out" \
    -skipPackagePluginValidation -skipMacroValidation \
    MARKETING_VERSION="$marketing" CURRENT_PROJECT_VERSION="$BUILD_NUMBER" \
    ${archs[@]+"${archs[@]}"} "${signing[@]}" archive >"$log" 2>&1; then
    grep -E "error:|\*\* ARCHIVE" "$log" | sort -u | head -50
    echo "Full log: $log" >&2
    return 1
  fi
  grep -E "^$apple/.*warning:" "$log" | sort -u | head -20 || true
  grep -E "\*\* ARCHIVE" "$log" | tail -1
  rm -f "$log"

  local app="$out/Products/Applications/UwULock.app" plist
  [ -d "$app" ] || die "no UwULock.app in $out"
  if [ -n "${APPLE_TEAM_ID:-}" ]; then
    entitle "$kind" "$app" ${archs[@]+"${archs[@]}"} MARKETING_VERSION="$marketing" CURRENT_PROJECT_VERSION="$BUILD_NUMBER"
  fi
  [ "$kind" = ios ] && plist="$app/Info.plist" || plist="$app/Contents/Info.plist"
  plutil -extract CFBundleIdentifier raw "$plist" | grep -qx "$bundle" || die "$app isn't $bundle"
  [ -z "${APPLE_TEAM_ID:-}" ] || plutil -extract UwULockKeychainGroup raw "$plist" | grep -q "^$APPLE_TEAM_ID\\." ||
    die "$plist: UwULockKeychainGroup has no team prefix"
  [ "$kind" = ios ] || universal "$app/Contents/MacOS/UwULock"
  echo "$app: $bundle $(plutil -extract CFBundleShortVersionString raw "$plist") ($(plutil -extract CFBundleVersion raw "$plist"))"
}

# Signs an archived app ad-hoc with each target's entitlements, $(TeamIdentifierPrefix) and
# $(AppIdentifierPrefix) resolved for APPLE_TEAM_ID: exportArchive takes the entitlements from
# these signatures when it signs for real (and checks them against the profiles).
entitle() {
  local kind="$1" app="$2" settings sdk name file i=0 bundle runtime=()
  shift 2
  sdk=iphoneos
  if [ "$kind" != ios ]; then sdk=macosx runtime=(--options runtime); fi
  # Each target's entitlements file for this configuration and platform (the scheme alone lists
  # only the app, not the extensions it embeds).
  settings="$(mktemp)"
  xcodebuild -project "$apple/UwULock.xcodeproj" -alltargets -configuration "$config" -sdk "$sdk" \
    "$@" -showBuildSettings -json 2>/dev/null | plutil -convert xml1 -o "$settings" -
  local names=() files=()
  while name="$(/usr/libexec/PlistBuddy -c "Print :$i:buildSettings:FULL_PRODUCT_NAME" "$settings" 2>/dev/null)"; do
    names+=("$name")
    files+=("$(/usr/libexec/PlistBuddy -c "Print :$i:buildSettings:CODE_SIGN_ENTITLEMENTS" "$settings" 2>/dev/null || true)")
    i=$((i + 1))
  done
  rm -f "$settings"
  [ "$i" -gt 0 ] || die "no build settings for $config ($sdk)"
  entitlements_of() {
    local j
    for ((j = 0; j < ${#names[@]}; j++)); do
      [ "${names[j]}" != "$1" ] || { echo "${files[j]}"; return; }
    done
    die "$1: no target builds it"
  }

  # Sparkle's helpers and the frameworks first (no entitlements of their own), then the
  # extensions, then the app, whose signature seals the extensions as they are now.
  codesign --force --deep --sign - ${runtime[@]+"${runtime[@]}"} "$app" 2>&1 | grep -v 'replacing existing signature' || true
  local plugins="$app/Contents/PlugIns"
  [ "$kind" != ios ] || plugins="$app/PlugIns"
  for bundle in "$plugins"/*.appex "$app"; do
    [ -d "$bundle" ] || continue
    file="$(entitlements_of "$(basename "$bundle")")"
    [ -n "$file" ] || continue
    entitle_bundle "$bundle" "$file" ${runtime[@]+"${runtime[@]}"}
  done
  codesign --verify --deep --strict "$app"
}

entitle_bundle() {
  local bundle="$1" file="$2" resolved
  shift 2
  [ -d "$bundle" ] || die "$(basename "$bundle") isn't in the archive"
  resolved="$(mktemp)"
  sed -e "s/\$(TeamIdentifierPrefix)/$APPLE_TEAM_ID./g" -e "s/\$(AppIdentifierPrefix)/$APPLE_TEAM_ID./g" \
    "$apple/$file" >"$resolved"
  # shellcheck disable=SC2016 # a literal $(
  ! grep -qF '$(' "$resolved" || die "$file has a variable entitle() doesn't resolve"
  codesign --force --sign - "$@" --entitlements "$resolved" "$bundle" 2>&1 | grep -v 'replacing existing signature' || true
  echo "  $(basename "$bundle"): $file"
  rm -f "$resolved"
}

cmd_ipa() {
  local archive="${1:?ios.xcarchive}" out="${2:?out.ipa}" work
  [ -d "$archive/Products/Applications/UwULock.app" ] || die "no UwULock.app in $archive"
  work="$(mktemp -d)"
  mkdir -p "$work/Payload" "$(dirname "$out")"
  ditto "$archive/Products/Applications/UwULock.app" "$work/Payload/UwULock.app"
  rm -f "$out"
  (cd "$work" && zip -qry out.ipa Payload)
  mv "$work/out.ipa" "$out"
  rm -rf "$work"
  echo "$out"
}

cmd_export() {
  local archive="${1:?archive}" kind="${2:?product}" profiles="${3:?profiles folder}" out="${4:?out folder}" options log
  product "$kind"
  mkdir -p "$out"
  options="$(mktemp -t ExportOptions).plist"
  export_options "$kind" "$profiles" "$options"
  log="$(mktemp)"
  if ! xcodebuild -exportArchive -archivePath "$archive" -exportPath "$out" -exportOptionsPlist "$options" >"$log" 2>&1; then
    grep -E "error|\*\* EXPORT" "$log" | sort -u | head -40
    echo "Full log: $log" >&2
    return 1
  fi
  grep -E "\*\* EXPORT" "$log" | tail -1
  rm -f "$log" "$options"
  case "$kind" in
    ios) ls "$out"/*.ipa ;;
    mas) ls "$out"/*.pkg ;;
    direct)
      codesign --verify --deep --strict --verbose=2 "$out/UwULock.app"
      codesign -d --verbose=2 "$out/UwULock.app" 2>&1 | grep -E "^(Authority|TeamIdentifier|Runtime Version|flags)" || true
      ;;
  esac
}

cmd_notarize() {
  local file="${1:?app or dmg}" submit
  if [ "${UWULOCK_SKIP_NOTARIZE:-}" = 1 ]; then
    echo "--- notarize: skipped (UWULOCK_SKIP_NOTARIZE=1): $file"
    return 0
  fi
  : "${ASC_KEY_PATH:?}" "${ASC_KEY_ID:?}" "${ASC_ISSUER_ID:?}"
  submit="$file"
  if [ -d "$file" ]; then
    submit="$(mktemp -d)/$(basename "$file" .app).zip"
    ditto -c -k --keepParent "$file" "$submit"
  fi
  echo "--- notarize: $file"
  xcrun notarytool submit "$submit" --key "$ASC_KEY_PATH" --key-id "$ASC_KEY_ID" \
    --issuer "$ASC_ISSUER_ID" --wait --timeout 30m
  [ "$submit" = "$file" ] || rm -f "$submit"
  xcrun stapler staple "$file"
  xcrun stapler validate "$file"
}

cmd_adhoc() {
  local app="${1:?UwULock.app}" bundle saved key i=0
  [ -d "$app/Contents" ] || die "no Mac app at $app"
  # The extensions' and the app's entitlements as the archive signed them, less what only a
  # provisioning profile allows.
  saved="$(mktemp -d)"
  local bundles=("$app"/Contents/PlugIns/*.appex "$app")
  for bundle in "${bundles[@]}"; do
    [ -d "$bundle" ] || continue
    codesign -d --entitlements - --xml "$bundle" >"$saved/$i.plist" 2>/dev/null || true
    for key in keychain-access-groups com.apple.security.application-groups \
      com.apple.developer.authentication-services.autofill-credential-provider \
      com.apple.application-identifier com.apple.developer.team-identifier; do
      [ ! -s "$saved/$i.plist" ] || /usr/libexec/PlistBuddy -c "Delete :$key" "$saved/$i.plist" >/dev/null 2>&1 || true
    done
    i=$((i + 1))
  done
  # Everything ad-hoc (Sparkle's helpers, the frameworks), then the extensions and the app again
  # with their entitlements.
  codesign --force --deep --sign - --options runtime "$app" 2>&1 | grep -v 'replacing existing signature' || true
  i=0
  for bundle in "${bundles[@]}"; do
    [ -d "$bundle" ] || continue
    if [ -s "$saved/$i.plist" ]; then
      codesign --force --sign - --options runtime --entitlements "$saved/$i.plist" "$bundle" 2>&1 |
        grep -v 'replacing existing signature' || true
    fi
    i=$((i + 1))
  done
  rm -rf "$saved"
  codesign --verify --deep --strict "$app"
  echo "$app: ad-hoc signed"
}

cmd_dmg() {
  local app="${1:?UwULock.app}" out="${2:?out.dmg}" stage
  [ -d "$app" ] || die "no app at $app"
  stage="$(mktemp -d)"
  ditto "$app" "$stage/UwULock.app"
  ln -s /Applications "$stage/Applications"
  mkdir -p "$(dirname "$out")"
  rm -f "$out"
  hdiutil create -quiet -volname UwULock -srcfolder "$stage" -fs APFS -format ULFO "$out"
  rm -rf "$stage"
  if [ -n "${APPLE_SIGNING_IDENTITY:-}" ]; then
    codesign --force --timestamp --sign "$APPLE_SIGNING_IDENTITY" "$out"
    codesign --verify --strict "$out"
  fi
  echo "$out ($(du -h "$out" | cut -f1))"
}

cmd_upload() {
  local file="${1:?file}" platform="${2:?ios or macos}"
  : "${ASC_KEY_PATH:?}" "${ASC_KEY_ID:?}" "${ASC_ISSUER_ID:?}"
  API_PRIVATE_KEYS_DIR="$(dirname "$ASC_KEY_PATH")" xcrun altool --upload-app --file "$file" --type "$platform" \
    --apiKey "$ASC_KEY_ID" --apiIssuer "$ASC_ISSUER_ID" --output-format normal
}

# --- the whole release -----------------------------------------------------------------------

# Xcode 27 for this run only (DEVELOPER_DIR); the Mac's own selection stays as it is.
use_xcode() {
  local app found xcode
  # By version, not by name: Xcode.app from the App Store as well as Xcode_27.1.app.
  xcode="$(for app in /Applications/Xcode*.app; do
    found="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$app/Contents/version.plist" 2>/dev/null || true)"
    if [ "${found%%.*}" = 27 ]; then printf '%s\t%s\n' "$found" "$app"; fi
  done | sort -V | tail -n 1 | cut -f 2)"
  [ -n "$xcode" ] || die "No Xcode 27 in /Applications"
  export DEVELOPER_DIR="$xcode/Contents/Developer"
  xcodebuild -version
}

# XcodeGen in a fixed release, checked by its SHA-256, not whatever Homebrew has.
use_xcodegen() {
  local version=2.46.0 sum=4d9e34b62172d645eed6457cac13fc222569974098ef4ee9c3368bedf0196806
  local dir="$root/target/tools/xcodegen-$version" zip
  if [ ! -x "$dir/xcodegen/bin/xcodegen" ]; then
    zip="$(mktemp)"
    curl -sSLf --retry 3 -o "$zip" "https://github.com/yonaskolb/XcodeGen/releases/download/$version/xcodegen.zip"
    echo "$sum  $zip" | shasum -a 256 -c - >/dev/null || die "xcodegen.zip doesn't match its checksum"
    rm -rf "$dir"
    mkdir -p "$dir"
    unzip -q "$zip" -d "$dir"
    rm -f "$zip"
  fi
  export PATH="$dir/xcodegen/bin:$PATH"
}

# The login keychain's valid identity whose name starts with <prefix>, as "<SHA-1> <name>"; nothing
# without one. (The installer certificate is no codesigning identity, so no `-p codesigning`.)
identity() {
  security find-identity -v | sed -nE 's/^ *[0-9]+\) ([0-9A-F]{40}) "(.*)"$/\1 \2/p' |
    awk -v prefix="$1: " 'index(substr($0, 42), prefix) == 1 && !seen++'
}

# Signs <archive> for real: the certificate as PEM and its profiles (asc.mjs), then `export`.
sign_archive() { # <product> <archive> <"<SHA-1> <name>"> <out folder>
  local kind="$1" archive="$2" found="$3" out="$4" work platform
  case "$kind" in ios) platform=ios ;; mas) platform=macos ;; direct) platform=direct ;; esac
  work="$(mktemp -d)"
  security find-certificate -c "${found#* }" -p >"$work/signing.pem"
  # Two certificates of one name (a renewed one): the profiles have to be for the one that signs.
  openssl x509 -in "$work/signing.pem" -noout -fingerprint -sha1 | tr -d ':' | grep -qi "${found%% *}" ||
    die "The keychain has several certificates named \"${found#* }\"; remove the old one"
  node "$root/scripts/asc.mjs" profiles "$platform" "$work/signing.pem" "$work/profiles"
  rm -rf "$out"
  APPLE_SIGNING_IDENTITY="${found%% *}" cmd_export "$archive" "$kind" "$work/profiles" "$out"
  rm -rf "$work"
}

# The Safari extension's files: artifact `extension-safari` of the tag's installers.yml run, which
# may still be running (up to 45 minutes).
fetch_safari() { # <commit> <tag> <folder>
  local commit="$1" tag="$2" out="$3" run id status zip deadline=$((SECONDS + 2700))
  zip="$(mktemp -d)"
  echo "--- Safari extension: from the installers.yml run of $tag"
  while :; do
    run="$(gh run list --repo MinifyX/UwULock-Client --workflow installers.yml --commit "$commit" --event push \
      --branch "$tag" --limit 1 --json databaseId,status --jq '.[] | "\(.databaseId) \(.status)"')" || run="" # offline for a moment
    id="${run%% *}" status="${run#* }"
    if [ -n "$id" ] && gh run download "$id" --repo MinifyX/UwULock-Client --name extension-safari --dir "$zip" 2>/dev/null; then
      break
    fi
    [ "$status" != completed ] || die "The installers.yml run $id left no extension-safari"
    [ "$SECONDS" -lt "$deadline" ] || die "No Safari extension from CI after 45 minutes"
    sleep 30
  done
  rm -rf "$out" "$out.part"
  mkdir -p "$out.part"
  unzip -q "$zip/UwULock-extension-safari.zip" -d "$out.part"
  [ -f "$out.part/manifest.json" ] || die "extension-safari has no manifest.json"
  mv "$out.part" "$out"
  rm -rf "$zip"
}

cmd_all() {
  local store=true trial=false arg
  for arg in "$@"; do
    case "$arg" in
      --no-store) store=false ;;
      --try) trial=true store=false ;;
      *) die "all: --no-store or --try, not '$arg'" ;;
    esac
  done
  [ "$(uname -s)" = Darwin ] || die "The Apple builds need a Mac"
  # Nothing from the caller's shell decides how this signs.
  unset APPLE_SIGNING_IDENTITY APPLE_INSTALLER_IDENTITY UWULOCK_SKIP_NOTARIZE UWULOCK_SAFARI_SKIP UWULOCK_SAFARI_EXTENSION

  # --- everything it needs, before the long part
  local version commit tool
  for tool in node git gh unzip; do command -v "$tool" >/dev/null || die "$tool is missing"; done
  command -v cargo >/dev/null && command -v rustup >/dev/null || export PATH="/opt/homebrew/opt/rustup/bin:$PATH"
  command -v cargo >/dev/null && command -v rustup >/dev/null || die "Rust is missing: brew install rustup && rustup default stable"
  version="$(node -p 'JSON.parse(require("fs").readFileSync(process.argv[1], "utf8")).version' "$root/apps/desktop/src-tauri/tauri.conf.json")"
  commit="$(git -C "$root" rev-parse HEAD)"
  [ -z "$(git -C "$root" status --porcelain --untracked-files=no)" ] || die "The working tree has uncommitted changes"
  if ! $trial; then
    [ "$(git -C "$root" rev-parse -q --verify "refs/tags/v$version^{commit}")" = "$commit" ] ||
      die "HEAD isn't v$version. Check out the tag first (or --try)."
  fi

  local distribution="" installer="" developer_id=""
  if ! $trial; then developer_id="$(identity 'Developer ID Application')"; fi
  if $store; then
    distribution="$(identity 'Apple Distribution')"
    installer="$(identity '3rd Party Mac Developer Installer')"
    [ -n "$installer" ] || installer="$(identity 'Mac Installer Distribution')"
    [ -n "$distribution" ] && [ -n "$installer" ] ||
      die "TestFlight needs the Apple Distribution and the Mac installer certificate in the login keychain (or --no-store)"
  fi
  if $store || [ -n "$developer_id" ]; then
    [ -f "${ASC_KEY_PATH:-}" ] || die "ASC_KEY_PATH has to be the App Store Connect key, AuthKey_<key id>.p8 (is its drive connected?)"
    ASC_KEY_ID="$(basename "$ASC_KEY_PATH" .p8)"
    ASC_KEY_ID="${ASC_KEY_ID#AuthKey_}"
    if [ -z "${ASC_ISSUER_ID:-}" ] && [ -f "$(dirname "$ASC_KEY_PATH")/ISSUER.txt" ]; then
      ASC_ISSUER_ID="$(tr -d '[:space:]' <"$(dirname "$ASC_KEY_PATH")/ISSUER.txt")"
    fi
    [ -n "${ASC_ISSUER_ID:-}" ] || die "The issuer ID is missing: ASC_ISSUER_ID, or ISSUER.txt next to the App Store Connect key"
    export ASC_KEY_PATH ASC_KEY_ID ASC_ISSUER_ID
  fi
  use_xcode
  use_xcodegen

  # --- what is done stays done: every step leaves its result under its final name only once complete
  local state="$root/target/apple-release/$commit" kind signed=ad-hoc plist
  if $trial; then state="$state-try"; fi
  mkdir -p "$state/files"
  # The same for all three products; grows with every release (App Store Connect and Sparkle).
  [ -s "$state/build" ] || echo "$(date -u +%Y%m%d).$((10#$(date -u +%H%M)))" >"$state/build"
  BUILD_NUMBER="$(cat "$state/build")"
  export BUILD_NUMBER UWULOCK_VERSION="$version" UWULOCK_FFI_PREBUILT=1
  # Not a secret, it is in every signed app.
  export APPLE_TEAM_ID="${APPLE_TEAM_ID:-7N8YX2CL7J}"
  # Apart from the everyday builds; sparkle.mjs finds sign_update in here.
  derived="$apple/build/DerivedData-release"
  # The Mac stays awake as long as this runs.
  caffeinate -i -w $$ &

  echo "▸ UwULock $version ($BUILD_NUMBER), ${commit:0:7}"
  if $trial; then
    export UWULOCK_SAFARI_SKIP=1
  else
    [ -d "$state/safari" ] || fetch_safari "$commit" "v$version" "$state/safari"
    export UWULOCK_SAFARI_EXTENSION="$state/safari"
  fi
  if [ ! -d "$state/ios.xcarchive" ] || [ ! -d "$state/mas.xcarchive" ] || [ ! -d "$state/direct.xcarchive" ]; then
    rm -rf "$derived"
    "$root/scripts/apple-xcframework.sh" --universal --force
  fi
  for kind in ios mas direct; do
    [ ! -d "$state/$kind.xcarchive" ] || continue
    cmd_archive "$kind" "$state/part.xcarchive"
    mv "$state/part.xcarchive" "$state/$kind.xcarchive"
  done
  [ -f "$state/files/UwULock-ios.ipa" ] || cmd_ipa "$state/ios.xcarchive" "$state/files/UwULock-ios.ipa"

  # UwULock-macos.json is written last: with it, the disk image is complete.
  if [ ! -f "$state/files/UwULock-macos.json" ]; then
    rm -rf "$state/direct"
    if [ -n "$developer_id" ]; then
      signed=developer-id
      sign_archive direct "$state/direct.xcarchive" "$developer_id" "$state/direct"
      cmd_notarize "$state/direct/UwULock.app"
      APPLE_SIGNING_IDENTITY="${developer_id%% *}" cmd_dmg "$state/direct/UwULock.app" "$state/files/UwULock-macos-universal.dmg"
      cmd_notarize "$state/files/UwULock-macos-universal.dmg"
    else
      mkdir -p "$state/direct"
      ditto "$state/direct.xcarchive/Products/Applications/UwULock.app" "$state/direct/UwULock.app"
      cmd_adhoc "$state/direct/UwULock.app"
      cmd_dmg "$state/direct/UwULock.app" "$state/files/UwULock-macos-universal.dmg"
    fi
    plist="$state/direct/UwULock.app/Contents/Info.plist"
    # What `pnpm release` needs for the appcast and the notes (scripts/release.mjs).
    cat >"$state/part.json" <<EOF
{
  "version": "$(plutil -extract CFBundleShortVersionString raw "$plist")",
  "build": "$(plutil -extract CFBundleVersion raw "$plist")",
  "minimumSystemVersion": "$(plutil -extract LSMinimumSystemVersion raw "$plist")",
  "signing": "$signed"
}
EOF
    mv "$state/part.json" "$state/files/UwULock-macos.json"
  fi
  cat "$state/files/UwULock-macos.json"

  # Last, because an upload can't be taken back.
  if $store; then
    if [ ! -f "$state/uploaded-ios" ]; then
      sign_archive ios "$state/ios.xcarchive" "$distribution" "$state/store-ios"
      cmd_upload "$state/store-ios/UwULock.ipa" ios
      touch "$state/uploaded-ios"
    fi
    if [ ! -f "$state/uploaded-mas" ]; then
      export APPLE_INSTALLER_IDENTITY="${installer#* }"
      sign_archive mas "$state/mas.xcarchive" "$distribution" "$state/store-mas"
      cmd_upload "$state/store-mas/UwULock.pkg" macos
      touch "$state/uploaded-mas"
    fi
    echo "✓ TestFlight has both builds once Apple has processed them"
  else
    echo "! TestFlight left out"
  fi
  echo "✓ $state/files"
}

command="${1:-}"
[ $# -eq 0 ] || shift
case "$command" in
  all | archive | ipa | export | notarize | adhoc | dmg | upload) "cmd_$command" "$@" ;;
  *)
    echo "Usage: scripts/apple-release.sh all|archive|ipa|export|notarize|adhoc|dmg|upload … (see the head of this file)" >&2
    exit 2
    ;;
esac
