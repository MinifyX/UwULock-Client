import { listen } from '@tauri-apps/api/event';
import { Button, PasswordInput } from '@uwusuite/design';
import { useEffect, useState, type FormEvent } from 'react';
import { errorText } from '../lib/errors';
import { t, useLanguage } from '../lib/i18n';
import {
  onSshAgentRequest,
  serverText,
  sshAgentAnswer,
  sshAgentRequest,
  type SshAgentAnswer,
  type SshAgentRequest,
} from '../lib/sshAgent';
import { Modal } from './Modal';

/**
 * A program wants a signature from UwULock's SSH agent (docs/ssh-agent.md):
 * a login to a server, a Git commit, a file. Nothing is signed without a yes
 * here, or a grant the person gave for this key, this server and this
 * program for 15 minutes.
 *
 * Like the passkey dialog: it starts on "Ablehnen", its yes only works after
 * a moment, the server comes first and large, and who asks is shown as a
 * hint, not proof. While the vault is locked the request waits in a notice.
 */

/** How long the yes stays off after a request turns up, in ms. */
const ARM_AFTER = 700;

export function SshAgentRequestDialog() {
  useLanguage();
  const [request, setRequest] = useState<SshAgentRequest | null>(null);
  const [password, setPassword] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [armed, setArmed] = useState(false);

  useEffect(() => {
    const load = () =>
      void sshAgentRequest()
        .then((next) => {
          setRequest((current) => {
            if (next?.id !== current?.id) {
              setPassword('');
              setError(null);
              setBusy(false);
              setArmed(false);
            }
            return next;
          });
        })
        .catch(() => setRequest(null));
    load();
    const stops = [onSshAgentRequest(load), listen('vault-status', load)];
    return () => stops.forEach((stop) => void stop.then((unlisten) => unlisten()));
  }, []);

  const requestId = request?.id;
  useEffect(() => {
    if (requestId === undefined) return;
    const timer = window.setTimeout(() => setArmed(true), ARM_AFTER);
    return () => window.clearTimeout(timer);
  }, [requestId]);

  if (!request) return null;

  const client = request.client || t('Ein Programm');
  const answer = async (choice: SshAgentAnswer, event?: FormEvent) => {
    event?.preventDefault();
    if (choice !== 'deny' && blocked) return;
    setBusy(true);
    setError(null);
    try {
      await sshAgentAnswer({
        id: request.id,
        answer: choice,
        password: request.verify && choice !== 'deny' ? password : null,
      });
      setRequest(null);
    } catch (failed) {
      setError(errorText(failed));
      setBusy(false);
    }
  };
  const decline = () => void answer('deny');

  if (request.locked) {
    return (
      <div className="notice passkey-notice" role="alert">
        <span>
          {t(
            '{client} möchte einen SSH-Schlüssel von UwULock. Entsperre den Tresor, um fortzufahren.',
            { client },
          )}
        </span>
        <Button size="sm" onClick={decline}>
          {t('Ablehnen')}
        </Button>
      </div>
    );
  }
  // Asked while locked, and now open: the request goes on by itself.
  if (request.kind === 'unlock') return null;

  const blocked = !armed || busy || (request.verify && !password);
  const git = request.target === 'signature' && request.namespace === 'git';
  const title =
    request.target === 'login'
      ? t('SSH-Anmeldung freigeben')
      : git
        ? t('Git-Commit signieren')
        : request.target === 'signature'
          ? t('Mit SSH-Schlüssel signieren')
          : t('SSH-Signatur freigeben');
  const where =
    request.target === 'login'
      ? request.server
        ? serverText(request.server)
        : request.hostFingerprint
          ? t('Unbekannter Server')
          : t('Server nicht genannt')
      : request.target === 'signature'
        ? git
          ? 'Git'
          : (request.namespace ?? '')
        : t('Unbekannter Zweck');
  const key = request.keyName || request.fingerprint;

  return (
    <Modal
      title={title}
      onCancel={decline}
      footer={
        <>
          <span className="spacer" />
          <Button data-secondary data-autofocus onClick={decline} disabled={busy}>
            {t('Ablehnen')}
          </Button>
          {request.canGrant && (
            <Button onClick={() => void answer('grant')} disabled={blocked}>
              {t('15 Minuten erlauben')}
            </Button>
          )}
          <Button variant="primary" onClick={() => void answer('once')} disabled={blocked}>
            {t('Einmal erlauben')}
          </Button>
        </>
      }
    >
      <form className="passkey-request" onSubmit={(event) => void answer('once', event)}>
        <p className="passkey-site">
          <strong>{where}</strong>
          {request.target === 'login' && request.user && <small> · {request.user}</small>}
        </p>
        <p>
          {request.target === 'login'
            ? t('{client} möchte sich mit dem Schlüssel „{key}“ als {user} anmelden.', {
                client,
                key,
                user: request.user ?? '?',
              })
            : request.target === 'signature'
              ? t('{client} möchte mit dem Schlüssel „{key}“ signieren ({namespace}).', {
                  client,
                  key,
                  namespace: request.namespace ?? '',
                })
              : t(
                  '{client} möchte mit dem Schlüssel „{key}“ etwas signieren, das UwULock nicht erkennt.',
                  { client, key },
                )}
        </p>

        {request.forwarded && (
          <p className="notice" data-tone="error">
            {t(
              'Die Anfrage kommt über einen weitergeleiteten Agent, also von einem anderen Rechner. Lehne ab, wenn du das nicht erwartest.',
            )}
          </p>
        )}

        {request.target === 'login' &&
          !request.server &&
          request.hostFingerprint &&
          (request.hostVerified ? (
            <p className="notice">
              {t('UwUSSH kennt diesen Server nicht. Sein Schlüssel: {fingerprint}', {
                fingerprint: request.hostFingerprint,
              })}
            </p>
          ) : (
            <p className="notice" data-tone="error">
              {t(
                'Das Programm nennt den Server nur, ohne dass er es bestätigt hat (kein session-bind). Sein angeblicher Schlüssel: {fingerprint}',
                { fingerprint: request.hostFingerprint },
              )}
            </p>
          ))}

        <dl className="ssh-request-facts">
          <dt>{t('Schlüssel')}</dt>
          <dd>
            {key}
            {request.source === 'uwussh' && <small> · UwUSSH</small>}
            <br />
            <code>{request.fingerprint}</code>
          </dd>
          <dt>{t('Wer fragt')}</dt>
          <dd>{request.chain.length > 0 ? request.chain.join(' ← ') : t('unbekannt')}</dd>
        </dl>

        <p className="text-caption text-muted">
          {t(
            'Wer fragt, sagt dein System. Das ist ein Hinweis, kein Beweis: Lehne ab, wenn gerade niemand eine Verbindung oder Signatur gestartet hat.',
          )}
        </p>

        {request.verify && (
          <label className="field">
            <span>{t('Dieser Schlüssel fragt nach dem Master-Passwort')}</span>
            <PasswordInput
              className="password-input"
              value={password}
              onChange={(e) => setPassword(e.target.value)}
              disabled={busy}
            />
          </label>
        )}

        {request.waiting > 0 && (
          <p className="text-caption text-muted">
            {request.waiting === 1
              ? t('Danach wartet noch eine Anfrage.')
              : t('Danach warten noch {count} Anfragen.', { count: String(request.waiting) })}
          </p>
        )}

        {error && (
          <p className="form-error" role="alert">
            {error}
          </p>
        )}
      </form>
    </Modal>
  );
}
