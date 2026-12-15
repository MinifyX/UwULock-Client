// A scanned 2FA QR code → the editor's form or the import (src/lib/otpScan.ts),
// without Tauri: node --test apps/desktop/test/

import assert from 'node:assert/strict';
import { test } from 'node:test';
import './dom.ts';
import type { OtpScan, ScannedAccount } from '../src/lib/api.ts';
import { readOtp, scannedExport, scannedForm } from '../src/lib/otpScan.ts';

const key = 'otpauth://totp/Example:nyu%40example.com?secret=JBSWY3DPEHPK3PXP&issuer=Example';
const nyu: ScannedAccount = { issuer: 'Example', account: 'nyu@example.com', totp: key };

test('a picture with several codes: the first two-step key wins, others are passed over', async () => {
  const seen: string[] = [];
  const scan = async (text: string): Promise<OtpScan> => {
    seen.push(text);
    if (!text.startsWith('otpauth')) throw { kind: 'not-otp', message: 'no' };
    return { accounts: [nyu], skipped: 0 };
  };
  const found = await readOtp(['https://example.com/menu', key, 'otpauth://other'], scan);
  assert.deepEqual(found.accounts, [nyu]);
  assert.deepEqual(seen, ['https://example.com/menu', key]);
});

test('no code at all, or none with a key, fails as not-otp', async () => {
  const scan = async (): Promise<OtpScan> => {
    throw { kind: 'not-otp', message: 'no' };
  };
  await assert.rejects(readOtp([], scan), { kind: 'not-otp' });
  await assert.rejects(readOtp(['hello'], scan), { kind: 'not-otp' });
});

test('one account fills a new login: issuer as name, account as user, the key as TOTP', () => {
  assert.deepEqual(scannedForm(nyu), {
    name: 'Example',
    username: 'nyu@example.com',
    totp: { mode: 'value', value: key },
  });
  assert.equal(scannedForm({ ...nyu, issuer: '' }).name, 'nyu@example.com');
});

test("Google Authenticator's export becomes one login per account for the import", () => {
  const other: ScannedAccount = { issuer: '', account: 'mini@example.org', totp: key };
  const data = scannedExport([nyu, other]);
  assert.equal(data.encrypted, false);
  assert.deepEqual(
    data.items.map((item) => [item.type, item.name, item.login?.username, item.login?.totp]),
    [
      [1, 'Example', 'nyu@example.com', key],
      [1, 'mini@example.org', 'mini@example.org', key],
    ],
  );
});
