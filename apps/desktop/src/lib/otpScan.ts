/**
 * Two-step keys from a QR code (the phone's camera or a screenshot): which of
 * the codes found holds one, and what becomes of it — a new login's form, or
 * Google Authenticator's export with several accounts as one import. Plain
 * TypeScript for the tests (test/otp-scan.test.ts); the words are in mobile/qrScan.tsx.
 */

import type { OtpScan, ScannedAccount } from './api.ts';
import { t } from './import/i18n.ts';
import { ItemType, type BitwardenExport } from './import/types.ts';
import type { Form } from './itemForm.ts';

/**
 * The first of `texts` (a picture can hold several codes) that is a two-step
 * key; fails like `scan` with the last code's error, or `not-otp` for none.
 */
export async function readOtp(
  texts: string[],
  scan: (text: string) => Promise<OtpScan>,
): Promise<OtpScan> {
  let last: unknown = { kind: 'not-otp', message: 'No QR code.' };
  for (const text of texts) {
    try {
      return await scan(text);
    } catch (e) {
      last = e;
    }
  }
  throw last;
}

/** What one scanned account puts into a new login's editor. */
export function scannedForm(account: ScannedAccount): Pick<Form, 'name' | 'username' | 'totp'> {
  return {
    name: account.issuer || account.account,
    username: account.account,
    totp: { mode: 'value', value: account.totp },
  };
}

/** Several accounts (Google Authenticator's export) as the import's JSON, one login each. */
export function scannedExport(accounts: ScannedAccount[]): BitwardenExport {
  return {
    encrypted: false,
    folders: [],
    items: accounts.map((account) => ({
      type: ItemType.Login,
      name: account.issuer || account.account || t('Zwei-Faktor-Schlüssel'),
      notes: null,
      favorite: false,
      reprompt: 0,
      folderId: null,
      fields: [],
      login: { username: account.account || null, password: null, totp: account.totp, uris: [] },
    })),
  };
}
