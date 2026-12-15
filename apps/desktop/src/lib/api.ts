/**
 * The calls into Rust, typed. Everything secret stays there: the page gets
 * names, usernames and notes, and a password only when someone asks to see
 * it (`revealField`). Copying goes from Rust straight to the clipboard.
 */

import { invoke } from '@tauri-apps/api/core';

export type Failure = { kind: string; message: string };

/** Errors from Rust arrive as `{ kind, message }`; anything else becomes one. */
export function failure(error: unknown): Failure {
  if (typeof error === 'object' && error !== null && 'kind' in error) return error as Failure;
  return { kind: 'unknown', message: String(error) };
}

export type ServerKind = 'bitwarden-us' | 'bitwarden-eu' | 'self-hosted';

/** One account in the switcher. */
export type AccountBrief = {
  id: string;
  label: string;
  email: string;
  name: string | null;
  server: string;
  serverKind: ServerKind;
  unlocked: boolean;
  active: boolean;
  lastSync: number | null;
};

export type Status = {
  state: 'logged-out' | 'locked' | 'unlocked';
  accountId: string | null;
  label: string | null;
  email: string | null;
  name: string | null;
  server: string | null;
  serverKind: ServerKind | null;
  serverUrl: string | null;
  lastSync: number | null;
  syncing: boolean;
  syncError: string | null;
  sessionExpired: boolean;
  /** Changes from other devices arrive as they happen, over this channel. */
  live: 'realtime' | 'hub' | null;
  /**
   * Unlocking with Windows Hello, or a phone's fingerprint or face: null where
   * there is none, else whether it is on.
   */
  hello: boolean | null;
  /**
   * What it unlocks with: `windowsHello`; `fingerprint`, `face`, `iris` or
   * `biometric` (Android); `faceId`, `touchId` or `opticId` (iOS).
   */
  helloKind: string | null;
  accounts: AccountBrief[];
};

export type TwoFactorMethod = {
  provider: number;
  kind: 'authenticator' | 'email' | 'yubikey' | 'duo' | 'webauthn' | 'u2f' | 'other';
  supported: boolean;
  hint: string | null;
};

export type LoginStep =
  | { step: 'done'; status: Status }
  | { step: 'two-factor'; methods: TwoFactorMethod[]; message: string | null }
  | { step: 'new-device' }
  /** After an SSO login: the master password opens the vault, or — `newAccount` — is set now. */
  | {
      step: 'sso-password';
      email: string;
      newAccount: boolean;
      /** What a new account's first master password has to be (the server's policy, at least 12). */
      policy: { minLength: number; minComplexity: number };
    };

/** `wifi` is a secure note with UwULock's marker field (lib/wifi.ts); saved as a `note`. */
export type ItemKind = 'login' | 'note' | 'card' | 'identity' | 'ssh-key' | 'wifi';

export type ItemSummary = {
  id: string;
  kind: ItemKind;
  name: string;
  subtitle: string | null;
  host: string | null;
  favorite: boolean;
  folderId: string | null;
  organizationId: string | null;
  collectionIds: string[];
  deleted: boolean;
  reprompt: boolean;
  /** False when the organisation hides this item's passwords from this member. */
  viewPassword: boolean;
  hasTotp: boolean;
  hasPassword: boolean;
  hasUsername: boolean;
  broken: boolean;
  revisionDate: string | null;
};

export type Folder = { id: string; name: string };
export type Collection = { id: string; organizationId: string; name: string };
export type Organization = { id: string; name: string };
export type Overview = {
  folders: Folder[];
  collections: Collection[];
  organizations: Organization[];
  skipped: number;
};

export type FieldKind = 'text' | 'hidden' | 'boolean' | 'linked';

export type ItemDetail = {
  summary: ItemSummary;
  locked: boolean;
  notes?: string | null;
  login?: {
    username: string | null;
    hasPassword: boolean;
    hasTotp: boolean;
    passwordRevisionDate: string | null;
    uris: { uri: string; match: number | null; host: string | null; openable: boolean }[];
    passkeys: number;
  } | null;
  card?: {
    cardholderName: string | null;
    brand: string | null;
    numberEnding: string | null;
    expMonth: string | null;
    expYear: string | null;
    hasCode: boolean;
  } | null;
  identity?: { name: string; sensitive: boolean; value: string | null }[] | null;
  sshKey?: { publicKey: string | null; fingerprint: string | null; hasPrivateKey: boolean } | null;
  fields?: {
    index: number;
    name: string | null;
    kind: FieldKind;
    value: string | null;
    hasValue: boolean;
  }[];
  passwordHistory?: { index: number; lastUsed: string | null }[];
  attachments?: number;
  creationDate?: string | null;
};

/**
 * `next` is the code of the following period; `showNext` is true in its last
 * 10 seconds. `copyField(id, 'totp-next')` copies the next code.
 */
export type TotpCode = {
  code: string;
  remaining: number;
  period: number;
  next: string;
  showNext: boolean;
};

/** A passkey of a login, nothing secret. `readable: false`: can only be deleted. */
export type PasskeyInfo = {
  index: number;
  readable: boolean;
  credentialId: string;
  /** Names this stored passkey for a delete, also an unreadable one. */
  fingerprint: string;
  rpId: string;
  rpName: string | null;
  userName: string | null;
  userDisplayName: string | null;
  creationDate: string;
  discoverable: boolean;
};

/**
 * What the editor sends back. A secret it never had — a password nobody
 * looked at, a card number, a hidden field — stays `null`, and Rust keeps the
 * value the item already has; `''` clears it.
 */
export type Draft = {
  /** A Wi-Fi network goes back as the secure note it is. */
  kind: Exclude<ItemKind, 'wifi'>;
  name: string;
  notes?: string | null;
  favorite: boolean;
  reprompt: boolean;
  folderId: string | null;
  /** The revision the editor started from; a newer item is a conflict. */
  revisionDate?: string | null;
  login?: {
    username?: string | null;
    password?: string | null;
    totp?: string | null;
    uris: { uri: string; match: number | null }[];
  };
  card?: {
    cardholderName?: string | null;
    brand?: string | null;
    number?: string | null;
    expMonth?: string | null;
    expYear?: string | null;
    code?: string | null;
  };
  /** By field name; a name that isn't in here keeps its value. */
  identity?: Record<string, string>;
  sshKey?: {
    privateKey?: string | null;
    publicKey?: string | null;
    fingerprint?: string | null;
  };
  fields: {
    name: string | null;
    kind: FieldKind;
    value?: string | null;
    /** Which field of the item this one was, for a value the editor never saw. */
    from: number | null;
  }[];
};

export type GeneratorOptions = {
  length: number;
  lowercase: boolean;
  uppercase: boolean;
  digits: boolean;
  symbols: boolean;
  avoidAmbiguous: boolean;
  /** At least this many of a set that is on (0 or 1: at least one). */
  minLowercase?: number;
  minUppercase?: number;
  minNumber?: number;
  minSpecial?: number;
};

/** `length` is raised to `required` (the minimums) when that is more. */
export type Generated = { password: string; bits: number; length: number; required: number };

export type UpdateInfo = { version: string; notes: string | null };
export type ProjectPage = 'source' | 'releases' | 'issues' | 'license' | 'suite';

export const vaultStatus = () => invoke<Status>('vault_status');
export const login = (
  server: { kind: ServerKind; url?: string },
  email: string,
  password: string,
) => invoke<LoginStep>('login', { server, email, password });
export const loginTwoFactor = (provider: number, code: string, remember: boolean) =>
  invoke<LoginStep>('login_two_factor', { provider, code, remember });
export const loginNewDevice = (code: string) => invoke<LoginStep>('login_new_device', { code });
export const loginSendEmail = () => invoke<void>('login_send_email');
export const loginCancel = () => invoke<void>('login_cancel');
/** Opens the system browser and waits for it to come back (self-hosted servers, computers only). */
export const loginSso = (server: { kind: ServerKind; url?: string }, email: string | null) =>
  invoke<LoginStep>('login_sso', { server, email });
export const loginSsoPassword = (password: string) =>
  invoke<LoginStep>('login_sso_password', { password });
export const unlock = (password: string) => invoke<Status>('unlock', { password });
/** The words of a phone's biometric dialog; Windows Hello brings its own. */
export type UnlockPrompt = {
  title: string;
  subtitle: string;
  cancel: string;
  /** macOS's Touch ID sheet: what completes "UwULock is trying to …". */
  reason?: string;
};
export const unlockWithHello = (prompt: UnlockPrompt) =>
  invoke<Status>('unlock_with_hello', { prompt });
export const setHello = (enabled: boolean, prompt: UnlockPrompt) =>
  invoke<Status>('set_hello', { enabled, prompt });
export const lock = () => invoke<void>('lock');
/** Without an id: the account on screen. The others stay. */
export const logout = (id?: string) => invoke<Status>('logout', { id: id ?? null });
export const switchAccount = (id: string) => invoke<Status>('switch_account', { id });
export const renameAccount = (id: string, label: string) =>
  invoke<Status>('rename_account', { id, label });
export const touch = () => invoke<void>('touch');
export const setSecurity = (
  autoLockMinutes: number | null,
  clipboardSeconds: number | null,
  lockWithSystem: boolean,
) => invoke<void>('set_security', { autoLockMinutes, clipboardSeconds, lockWithSystem });
export const syncNow = () => invoke<Status>('sync_now');
export const vaultOverview = () => invoke<Overview>('vault_overview');
export const vaultItems = () => invoke<ItemSummary[]>('vault_items');
export const vaultItem = (id: string) => invoke<ItemDetail>('vault_item', { id });
export const verifyReprompt = (id: string, password: string) =>
  invoke<void>('verify_reprompt', { id, password });
export const revealField = (id: string, field: string) =>
  invoke<string>('reveal_field', { id, field });
export const copyField = (id: string, field: string) => invoke<void>('copy_field', { id, field });
/** What the phone said to *Connect* (docs/wifi.md); `reason` with `unsupported`. */
export type WifiJoined = {
  outcome:
    'saved' | 'already-saved' | 'suggested' | 'declined' | 'disallowed' | 'unsupported' | 'failed';
  reason: string | null;
  message: string | null;
};
/** Android: hands a Wi-Fi item to the system. The password stays in Rust. */
export const wifiConnect = (id: string) => invoke<WifiJoined>('wifi_connect', { id });
/** Android: the system's Wi-Fi settings; `false` where there are none to open. */
export const wifiSettings = () => invoke<boolean>('wifi_settings');
export const copyGenerated = (text: string) => invoke<void>('copy_generated', { text });
/** Not secret (the AutoFill protocol): a plain copy that isn't cleared. */
export const copyText = (text: string) => invoke<void>('copy_text', { text });
export const totpCode = (id: string) => invoke<TotpCode>('totp_code', { id });
/** One two-step key from a QR code; `totp` is the `otpauth://totp/…` key a login stores. */
export type ScannedAccount = { issuer: string; account: string; totp: string };
/** `skipped`: keys that can't be used (HOTP, MD5, a broken secret). */
export type OtpScan = { accounts: ScannedAccount[]; skipped: number };
/**
 * A scanned QR code's two-step keys: one `otpauth://totp/…`, or Google
 * Authenticator's export with several. Fails with `not-otp` for any other code.
 */
export const scanOtp = (text: string) => invoke<OtpScan>('scan_otp', { text });
/**
 * The texts of the QR codes in a picture (a screenshot from the photo picker),
 * handed to Rust as raw bytes; empty if there is none. Read them with {@link scanOtp}.
 */
export async function decodeQrImage(file: Blob): Promise<string[]> {
  // Rust refuses more than 30 MB too; checked here first so a huge file isn't read into the page.
  if (file.size > 30 * 1024 * 1024)
    throw { kind: 'too-large', message: 'The picture is too large.' };
  const bytes = new Uint8Array(await file.arrayBuffer());
  return invoke<string[]>('decode_qr_image', bytes);
}
export const generatePassword = (options: GeneratorOptions) =>
  invoke<Generated>('generate_password', { options });
export const itemPasskeys = (id: string) => invoke<PasskeyInfo[]>('item_passkeys', { id });
/** With `credentialId`, only if the passkey at `index` still is that one (else `conflict`). */
export const deletePasskey = (id: string, index: number, credentialId: string | null) =>
  invoke<void>('delete_passkey', { id, index, credentialId });

/** Without an id: a new item. Returns the item's id. */
export const saveItem = (id: string | null, draft: Draft) =>
  invoke<string>('save_item', { id, draft });
export const setFavorite = (id: string, favorite: boolean) =>
  invoke<void>('set_favorite', { id, favorite });
export const setItemFolder = (id: string, folderId: string | null) =>
  invoke<void>('set_item_folder', { id, folderId });
export const deleteItem = (id: string, permanent: boolean) =>
  invoke<void>('delete_item', { id, permanent });
export const restoreItem = (id: string) => invoke<void>('restore_item', { id });
/** Without an id: a new folder. */
export const saveFolder = (id: string | null, name: string) =>
  invoke<string>('save_folder', { id, name });
export const deleteFolder = (id: string) => invoke<void>('delete_folder', { id });
export const openItemUri = (id: string, index: number) =>
  invoke<void>('open_item_uri', { id, index });
export const openWebVault = () => invoke<void>('open_web_vault');

/** `store`: an App Store build, which gets new versions from there and has no updater. */
export const distribution = () => invoke<'store' | 'direct'>('distribution');
export const setUpdateChannel = (channel: 'stable' | 'beta') =>
  invoke<void>('set_update_channel', { channel });
export const updateStatus = () => invoke<UpdateInfo | null>('update_status');
export const checkForUpdates = () => invoke<UpdateInfo | null>('check_for_updates');
export const installUpdate = () => invoke<void>('install_update');
export const openProjectPage = (page: ProjectPage) => invoke<void>('open_project_page', { page });

/** The page's theme, for the phone's status and navigation bars. */
export const setAppearance = (dark: boolean) => invoke<void>('set_appearance', { dark });
