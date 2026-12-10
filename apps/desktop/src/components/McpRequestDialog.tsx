import { Button } from '@uwusuite/design';
import { useEffect, useState } from 'react';
import { errorText } from '../lib/errors';
import { N_, t, useLanguage } from '../lib/i18n';
import { mcpAnswer, mcpRequest, onMcpRequest, type McpRequest, type McpTool } from '../lib/mcp';
import { Modal } from './Modal';

/**
 * An MCP client (docs/mcp.md) wants a secret or a change in the vault. One
 * yes covers this one call; nothing is remembered. Like the SSH agent's
 * dialog: it starts on "Ablehnen", its yes only works after a moment, and the
 * client's name is its own claim. A timeout or a lock answers no by itself.
 */

/** How long the yes stays off after a request turns up, in ms. */
const ARM_AFTER = 700;

const TITLES: Record<McpTool, string> = {
  get_username: N_('Benutzernamen herausgeben'),
  get_password: N_('Passwort herausgeben'),
  get_totp: N_('Einmalcode herausgeben'),
  create_login: N_('Login anlegen'),
  update_password: N_('Passwort ändern'),
};

const TEXTS: Record<McpTool, string> = {
  get_username: N_('{client} möchte den Benutzernamen dieses Eintrags lesen.'),
  get_password: N_('{client} möchte das Passwort dieses Eintrags lesen.'),
  get_totp: N_('{client} möchte den aktuellen Einmalcode dieses Eintrags lesen.'),
  create_login: N_('{client} möchte diesen Login im persönlichen Tresor anlegen.'),
  update_password: N_('{client} möchte das Passwort dieses Eintrags ersetzen.'),
};

export function McpRequestDialog() {
  useLanguage();
  const [request, setRequest] = useState<McpRequest | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [armed, setArmed] = useState(false);

  useEffect(() => {
    const load = () =>
      void mcpRequest()
        .then((next) => {
          setRequest((current) => {
            if (next?.id !== current?.id) {
              setError(null);
              setBusy(false);
              setArmed(false);
            }
            return next;
          });
        })
        .catch(() => setRequest(null));
    load();
    const stop = onMcpRequest(load);
    return () => void stop.then((unlisten) => unlisten());
  }, []);

  const requestId = request?.id;
  useEffect(() => {
    if (requestId === undefined) return;
    const timer = window.setTimeout(() => setArmed(true), ARM_AFTER);
    return () => window.clearTimeout(timer);
  }, [requestId]);

  if (!request) return null;

  const answer = async (choice: 'allow' | 'deny') => {
    if (choice === 'allow' && (!armed || busy)) return;
    setBusy(true);
    setError(null);
    try {
      await mcpAnswer(request.id, choice);
      setRequest(null);
    } catch (failed) {
      setError(errorText(failed));
      setBusy(false);
    }
  };
  const decline = () => void answer('deny');

  const client = request.client || t('Ein Programm');
  const item = request.item ?? '?';
  const creating = request.tool === 'create_login';

  return (
    <Modal
      title={t(TITLES[request.tool])}
      onCancel={decline}
      footer={
        <>
          <span className="spacer" />
          <Button data-secondary data-autofocus onClick={decline} disabled={busy}>
            {t('Ablehnen')}
          </Button>
          <Button variant="primary" onClick={() => void answer('allow')} disabled={!armed || busy}>
            {t('Einmal erlauben')}
          </Button>
        </>
      }
    >
      <div className="passkey-request">
        <p className="passkey-site">
          <strong>{item}</strong>
        </p>
        <p>{t(TEXTS[request.tool], { client })}</p>

        {/* For an existing item: its first host and folder, to tell items of the same name apart. */}
        <dl className="ssh-request-facts">
          {creating && request.username && (
            <>
              <dt>{t('Benutzername')}</dt>
              <dd>{request.username}</dd>
            </>
          )}
          {request.uri && (
            <>
              <dt>{t('Adresse')}</dt>
              <dd>
                <code>{request.uri}</code>
              </dd>
            </>
          )}
          {request.folder && (
            <>
              <dt>{t('In Ordner')}</dt>
              <dd>{request.folder}</dd>
            </>
          )}
          {request.password && (
            <>
              <dt>{t('Passwort')}</dt>
              <dd>{t('wird gesetzt (hier nicht angezeigt)')}</dd>
            </>
          )}
          <dt>{t('Wer fragt')}</dt>
          <dd>
            {client} <small>· {t('nennt sich selbst so')}</small>
          </dd>
        </dl>

        <p className="text-caption text-muted">
          {t(
            'Den Namen gibt das Programm selbst an. Lehne ab, wenn du gerade keinen Assistenten darum gebeten hast.',
          )}
        </p>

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
      </div>
    </Modal>
  );
}
