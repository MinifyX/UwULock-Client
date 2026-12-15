/** "Neuer Eintrag": which kind, then the editor. Also a new folder, and (Android) a 2FA QR code. */

import { haptic, ICONS, ListRow, ListSection } from '@uwusuite/design';
import type { LucideIcon } from 'lucide-react';
import { useState } from 'react';
import type { ItemKind, OtpScan, ScannedAccount } from '../../lib/api';
import { toastError } from '../../lib/errors';
import { t, useLanguage } from '../../lib/i18n';
import { importCollected } from '../../lib/import/run';
import { KIND_LABEL } from '../../lib/items';
import { scannedExport } from '../../lib/otpScan';
import { note } from '../../lib/toast';
import { importOutcomeError } from '../../components/ImportDialog';
import { skippedNote, useOtpScan } from '../qrScan';
import { useMobile } from '../state';
import { BigButton, ShortSheet } from '../ui';

export const KIND_ICON: Record<ItemKind, LucideIcon> = {
  login: ICONS.website,
  card: ICONS.card,
  identity: ICONS.identity,
  note: ICONS.note,
  'ssh-key': ICONS.sshKey,
  wifi: ICONS.wifi,
};

const KINDS: ItemKind[] = ['login', 'card', 'identity', 'note', 'ssh-key', 'wifi'];

export function NewItemSheet({ open, onClose }: { open: boolean; onClose: () => void }) {
  useLanguage();
  const { openSheet, closeSheet, android, data } = useMobile();
  // Google Authenticator's export: several accounts, shown before they go in.
  const [found, setFound] = useState<OtpScan | null>(null);
  const [busy, setBusy] = useState(false);
  const qr = useOtpScan((scan) => {
    const skipped = skippedNote(scan.skipped);
    const [first, ...more] = scan.accounts;
    if (!first) {
      if (skipped) note(skipped, { tone: 'error' });
      return;
    }
    if (more.length === 0) {
      if (skipped) note(skipped);
      openSheet({ kind: 'edit', id: null, type: 'login', scanned: first });
      return;
    }
    closeSheet();
    setFound(scan);
  });

  const create = async (accounts: ScannedAccount[]) => {
    setBusy(true);
    try {
      const outcome = await importCollected(scannedExport(accounts));
      if (outcome.error) {
        note(importOutcomeError(outcome), { tone: 'error' });
      } else {
        haptic('success');
        note(t('{n} Logins angelegt ✧', { n: outcome.imported }), { tone: 'success' });
      }
      setFound(null);
      await data.reload();
    } catch (e) {
      toastError(e);
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <ShortSheet open={open} onClose={onClose} title={t('Neuer Eintrag')}>
        <ListSection>
          {KINDS.map((kind) => (
            <ListRow
              key={kind}
              icon={KIND_ICON[kind]}
              title={t(KIND_LABEL[kind])}
              onClick={() => openSheet({ kind: 'edit', id: null, type: kind })}
            />
          ))}
        </ListSection>
        {android && (
          <>
            <div className="m-gap" />
            <ListSection>
              <ListRow icon={ICONS.qrCode} title={t('Aus QR-Code (2FA)')} onClick={qr.start} />
            </ListSection>
          </>
        )}
        <div className="m-gap" />
        <ListSection>
          <ListRow
            icon={ICONS.newFolder}
            iconTone="neutral"
            title={t('Neuer Ordner')}
            onClick={() => openSheet({ kind: 'folder', id: null, name: '' })}
          />
        </ListSection>
      </ShortSheet>
      {android && qr.element}
      {android && (
        <ShortSheet
          open={found !== null}
          onClose={() => !busy && setFound(null)}
          title={t('{n} Konten gefunden', { n: found?.accounts.length ?? 0 })}
        >
          <p className="m-confirm-text">
            {t('UwULock legt für jedes Konto einen Login mit seinem Einmal-Code an.')}
            {found && skippedNote(found.skipped) && <> {skippedNote(found.skipped)}</>}
          </p>
          <ListSection>
            {found?.accounts.map((account, index) => (
              <ListRow
                key={index}
                icon={ICONS.website}
                title={account.issuer || account.account}
                subtitle={account.issuer ? account.account : undefined}
              />
            ))}
          </ListSection>
          <div className="m-confirm-actions">
            <BigButton disabled={busy} onClick={() => found && void create(found.accounts)}>
              {t('{n} Logins anlegen', { n: found?.accounts.length ?? 0 })}
            </BigButton>
            <BigButton soft disabled={busy} onClick={() => setFound(null)}>
              {t('Abbrechen')}
            </BigButton>
          </div>
        </ShortSheet>
      )}
    </>
  );
}
