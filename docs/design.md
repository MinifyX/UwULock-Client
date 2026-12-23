# Design

UwULock looks like every UwU app because it is built from the suite's design
package, [@uwusuite/design](https://github.com/MinifyX/UwUSuite-Design): its
tokens, UwU Sans and the font picker, light, dark and high contrast, the
motion rules, the icons (Lucide through `Icon` and `ICONS`), the components
(Button, Dialog, Switch, Segmented, Select, SettingRow, Toaster, TitleBar,
Wordmark, …) and Nyu. The rules for all of that live there, in its `docs/`
(color, typography, icons, components, window, motion, nyu, tone), and the way
an app moves onto it in its
[docs/migration.md](https://github.com/MinifyX/UwUSuite-Design/blob/main/docs/migration.md).

This page is only about what is special about UwULock. A password manager is
opened for a few seconds at a time: find, copy, gone. The interface is built
for exactly that.

## Where things are

- `apps/desktop/src/styles/index.css` imports Tailwind, the package's
  `tailwind.css` and `font-picker.css`, then the app's own sheets into
  Tailwind's `components` layer (a utility class always wins over them).
- `styles/app.css`: the pieces only a vault needs, on the package's tokens —
  fields and checkboxes, the cards of rows an item is shown in, chips, the
  settings layout, the update hint, phone safe areas.
- One sheet per screen: `screens.css` (login, lock), `vault.css` (sidebar,
  list, tiles, menus), `detail.css` (an item and its editor), `generator.css`,
  `extras.css`, `wifi.css`, `passkeys.css`, `moving.css`, `health.css`,
  `suite.css`, `phone.css` (the phone layout, last).
- Theme, contrast and motion: Settings → Darstellung, through the package's
  `useAppearance()`; `/boot.js` (the package's `bootScript()`, a file because
  the CSP allows no inline script) puts them on `<html>` before the first
  paint. UwULock is dark until the person picks something.
- The font: Settings → Darstellung → Schrift, the package's choices and
  `applyUiFont()`, per device. A stored font that is no longer offered falls
  back to UwU Sans.

The browser extension's popup and passkey window take the same package and
the desktop's sheets for what they share (`apps/extension/src/popup/index.css`,
then `popup.css` for the popup's own layout, 380 px wide, without the
package's phone layout). The UI the extension shows inside web pages (the
field button, the save bar, the inline menu) gets none of it: a small sheet on
the suite's colours in a closed shadow root (`content/ui.ts`), so nothing leaks
into a page. Fonts are bundled, nothing is loaded from the network. The
installer (`apps/setup`) is always light, on the tile gradient (package
`docs/window.md`, Installers).

## What is UwULock's own

- **Values read exactly as stored.** Passwords, card numbers, one-time codes,
  fingerprints and keys are monospace with JetBrains Mono's ligatures off (the
  package's `.uwu-mono` rule, the app's `.mono`). A revealed password colours
  digits pink and symbols violet, so `l1I|` can be told apart.
- **Item tiles**: the first letter for logins, the kind's icon for everything
  else, in the package's six avatar tints. **No favicons by default**: fetching
  them would tell a server which sites are in the vault (only UwULock Server's
  site icons, and own icons, encrypted).
- **Details**: cards of rows, label above value, actions on the right — show,
  copy, open in the browser, quiet until the row is hovered (always there on a
  phone). Favourite, trash and **Bearbeiten** sit next to the name; editing
  opens a wide dialog, where a value the page never saw says so ("Bleibt, wie
  es ist") instead of showing dots that could be typed over.
- **The one-time code** counts down in a ring (an SVG of the app's, not an
  icon) and turns to the warning colour for its last five seconds; in its last
  ten, the next code shows below it with its own copy button.
- **Dialogs** are the package's `Dialog` (components/Modal.tsx), with three
  rules of the app's: a click beside a dialog doesn't close it (it would throw
  away what was typed), focus starts on the safe choice (`data-autofocus`,
  never on a `data-secondary` button), and Android's back button closes the
  top one (`lib/backStack.ts`). Security warnings use `tone="warning"`.
- **Checkboxes** are native inputs in the suite's colours (a pink filled box
  with a tick that pops in); on/off settings are the package's `Switch`.
- **Layout**: sidebar | list | details on a computer; one pane at a time below
  700 px (the package's `phone:` breakpoint): the list, the item over it, the
  folders in a drawer. On a phone the title bar is an app bar without window
  buttons, and iOS keeps out of the notch and the home indicator.
- **macOS** (package `docs/macos.md`; releases are the native app in
  `apps/apple`, this is the Tauri development build): the system's title bar
  with the traffic lights, and the title bar's actions in
  the menu bar (`setMacMenu()` in `App.tsx`): Einstellungen … on ⌘,, a
  **Tresor** menu with the generator (⌘G) and Sperren (⌘L), search (⌘F)
  under Bearbeiten. Travel mode, a pill in the title bar elsewhere, shows in
  the window's title and opens from the app menu. ⌘W hides the window and a
  click on the Dock icon brings it back; auto-lock keeps counting meanwhile.
  ⌘Q, the Dock and logging out go through the `uwu-macos` quit guard. Tooltips
  write shortcuts the platform's way (`lib/shortcuts.ts`, `withShortcut()`).
- **App icons** come from `brand/` through the package's tool:
  `pnpm --filter @uwulock/desktop icons` (`uwu-icons --mobile`), which sets
  the Dock icon into Apple's grid and writes the iOS set (flattened onto white
  afterwards, the App Store takes no transparency; CI copies it into
  the Xcode project). The icons are the suite's sticker icons (package
  `docs/app-icons.md`, `brand/app-icons-v2`); `uwulock-symbol.svg` is the
  sticker alone, the mono symbol stays the old one until the package has new
  ones. Android's adaptive launcher icon (the sticker in the safe zone, the old
  mono layer for themed icons), the native app's `AppIcon.appiconset` and the
  extension's `apps/extension/public/icons` are rendered from the same SVGs.

## Nyu

Nyu is the package's painted Nyu (design 2.x, package `docs/nyu.md`): the poses
come from the public Nyu repo (all rights reserved). `main.tsx` of the app, the setup and the
popup calls `loadNyuPoses('/nyu/', { app: 'schloss' })`; release builds fill
`public/nyu/` with the `nyu-assets` action (`require: true`: no build without Nyu). Without
them there is no Nyu at all (no outlines). For a local look, copy `assets/*.webp`
and `uwu.json` of the Nyu repo into `apps/desktop/public/nyu/` (gitignored).
The title bar and the about page show the app icon's sticker
(`components/AppSymbol.tsx`), never Nyu.

**Scenes** (the package's `NyuScene`):

| Scene   | When                              |
| ------- | --------------------------------- |
| welcome | The login screen                  |
| keys    | Two-step login                    |
| sleepy  | The lock screen, an empty section |
| vault   | No item picked                    |
| pick    | An empty vault                    |
| puzzled | A search without results          |
| about   | Über UwULock (the `schloss` pose) |

**Appearances** (`nyu/stage.tsx`): one painted pose, about a second and a
half, in a corner of the window. They take no clicks, never move the layout,
and a new one replaces the playing one.

| Appearance | Pose         | When                              | Reduced motion |
| ---------- | ------------ | --------------------------------- | -------------- |
| saved      | `froh`       | An item saved                     | still          |
| copied     | `zwinkert`   | A value copied (at most every 6s) | none           |
| trashed    | `papierkorb` | An item into the trash            | still          |
| shared     | `verschickt` | A Send made                       | still          |
| unlocked   | `schloss`    | The vault opened                  | none           |
| checked    | `jubelt`     | The password check done           | still          |
| generated  | `glitzer`    | _Neu würfeln_                     | none           |

Waiting shows the package's `NyuBusy` (`wartet`, floating, with its line).

## Tone of voice

The suite's tone (package `docs/tone.md`), with one rule that is not
negotiable here: **security is never playful.** A wrong master password, a
refused login, a re-prompt, a certificate problem: no kaomoji, no Nyu.
