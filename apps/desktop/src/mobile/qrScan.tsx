/**
 * Reading a QR code on Android: with the camera (tauri-plugin-barcode-scanner)
 * or from a picture in the gallery (a screenshot, to set up two-step login on
 * this very phone). Hands on the two-step keys found (lib/otpScan.ts).
 *
 * The scanner draws the camera *behind* the web view and makes the web view
 * transparent (`windowed`). While it runs the page hides everything but its
 * own frame and cancel button and lets its backgrounds go (mobile.css,
 * `data-qr-scanning`); afterwards it all comes back.
 */

import { haptic, ICONS, ListRow, ListSection } from '@uwusuite/design';
import {
  cancel,
  checkPermissions,
  Format,
  requestPermissions,
  scan,
} from '@tauri-apps/plugin-barcode-scanner';
import { useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { decodeQrImage, failure, scanOtp, type OtpScan } from '../lib/api';
import { useBackLayer } from '../lib/backStack';
import { toastError } from '../lib/errors';
import { t, useLanguage } from '../lib/i18n';
import { readOtp } from '../lib/otpScan';
import { note } from '../lib/toast';
import { BigButton, ShortSheet } from './ui';

const SCANNING = 'qrScanning';

/** "cancelled", should the plugin ever reject a scan that `cancel()` stopped. */
const wasCancelled = (e: unknown) => /cancel/i.test(String(e));

/** The scan's words for what went wrong (the general ones speak of the server). */
function scanErrorText(error: unknown): string | null {
  switch (failure(error).kind) {
    case 'not-otp':
      return t('Dieser QR-Code enthält keinen Schlüssel für Einmal-Codes.');
    case 'too-large':
      return t('Das Bild ist zu groß.');
    case 'invalid':
      return t('Das Bild lässt sich nicht lesen.');
    default:
      return null;
  }
}

/** "2 Schlüssel übersprungen" — HOTP and the like, which a login can't keep. */
export function skippedNote(skipped: number): string | null {
  if (skipped <= 0) return null;
  return skipped === 1
    ? t('1 Schlüssel übersprungen: UwULock kann nur zeitbasierte Codes (TOTP).')
    : t('{n} Schlüssel übersprungen: UwULock kann nur zeitbasierte Codes (TOTP).', {
        n: skipped,
      });
}

/** Says what went wrong in the scan's words where the general ones would speak of the server. */
function scanFailed(e: unknown) {
  const text = scanErrorText(e);
  if (text) note(text, { tone: 'error' });
  else toastError(e);
}

export function useOtpScan(onFound: (found: OtpScan) => void) {
  useLanguage();
  const [choosing, setChoosing] = useState(false);
  const [denied, setDenied] = useState(false);
  const [scanning, setScanning] = useState(false);
  const photo = useRef<HTMLInputElement>(null);
  const latest = useRef(onFound);
  useEffect(() => {
    latest.current = onFound;
  });
  const deliver = (texts: string[]) =>
    void readOtp(texts, scanOtp).then((keys) => latest.current(keys), scanFailed);

  // Counts scans: a scan that was cancelled must not deliver later.
  const attempt = useRef(0);
  // The plugin's cancel() clears its pending call before rejecting it, so the
  // scan's promise never settles: the page has to end the scan itself.
  const stop = () => {
    attempt.current += 1;
    setScanning(false);
    void cancel().catch(() => undefined);
  };
  useBackLayer(scanning, stop);
  useEffect(() => {
    if (!scanning) return;
    document.documentElement.dataset[SCANNING] = '';
    return () => {
      delete document.documentElement.dataset[SCANNING];
    };
  }, [scanning]);
  // Leaving the page mid-scan must not leave the camera on.
  const scanningNow = useRef(false);
  scanningNow.current = scanning;
  useEffect(
    () => () => {
      if (scanningNow.current) void cancel().catch(() => undefined);
    },
    [],
  );

  const camera = async () => {
    try {
      let state = await checkPermissions();
      if (state !== 'granted') state = await requestPermissions();
      if (state !== 'granted') {
        setDenied(true);
        haptic('error');
        return;
      }
      setChoosing(false);
      setScanning(true);
      const mine = ++attempt.current;
      const code = await scan({ windowed: true, formats: [Format.QRCode] });
      if (mine !== attempt.current) return;
      setScanning(false);
      haptic('success');
      deliver([code.content]);
    } catch (e) {
      setScanning(false);
      if (!wasCancelled(e)) toastError(e);
    }
  };

  const fromPicture = async (input: HTMLInputElement) => {
    const file = input.files?.[0];
    input.value = '';
    if (!file) return;
    setChoosing(false);
    try {
      const texts = await decodeQrImage(file);
      if (texts.length === 0) {
        note(t('Auf dem Bild ist kein QR-Code zu sehen.'), { tone: 'error' });
        return;
      }
      deliver(texts);
    } catch (e) {
      scanFailed(e);
    }
  };

  const element = (
    <>
      <ShortSheet open={choosing} onClose={() => setChoosing(false)} title={t('QR-Code scannen')}>
        <input
          ref={photo}
          type="file"
          accept="image/*"
          hidden
          onChange={(event) => void fromPicture(event.target)}
        />
        {denied && (
          <p className="m-confirm-text" role="alert">
            {t(
              'UwULock darf die Kamera nicht nutzen. Erlaube sie in den Android-Einstellungen unter Apps → UwULock → Berechtigungen – oder nimm einen Screenshot des QR-Codes und wähle ihn aus der Galerie.',
            )}
          </p>
        )}
        <ListSection>
          <ListRow icon={ICONS.camera} title={t('Mit der Kamera')} onClick={() => void camera()} />
          <ListRow
            icon={ICONS.addImage}
            title={t('Aus der Galerie')}
            onClick={() => photo.current?.click()}
          />
        </ListSection>
      </ShortSheet>
      {scanning &&
        createPortal(
          <div className="m-qr-scan" role="dialog" aria-modal aria-label={t('QR-Code scannen')}>
            <p className="m-qr-scan-hint">{t('Halte die Kamera auf den QR-Code.')}</p>
            <div className="m-qr-scan-frame" aria-hidden />
            <BigButton soft onClick={stop}>
              {t('Abbrechen')}
            </BigButton>
          </div>,
          document.body,
        )}
    </>
  );

  return {
    start: () => {
      setDenied(false);
      setChoosing(true);
    },
    element,
  };
}
