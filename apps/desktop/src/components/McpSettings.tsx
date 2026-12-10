import { Button } from '@uwusuite/design';
import { useEffect, useState, type ReactElement, type ReactNode } from 'react';
import { copyGenerated } from '../lib/api';
import { errorText, toastError } from '../lib/errors';
import { copiedText } from '../lib/format';
import { t, useLanguage } from '../lib/i18n';
import {
  httpConfig,
  mcpServer,
  renewMcpServer,
  setMcpServer,
  stdioConfig,
  type McpServer,
} from '../lib/mcp';
import { isMobile } from '../lib/platform';
import { getSettings } from '../lib/settings';
import { toast } from '../lib/toast';

type Row = (props: { label: string; description?: ReactNode; children: ReactNode }) => ReactElement;
type Toggle = (props: {
  label: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
}) => ReactElement;

/**
 * The switch for the MCP server (docs/mcp.md) and, while it is on, the token
 * and ready-made configs for MCP clients. Desktop only.
 */
export function McpSettings({ Row, Toggle }: { Row: Row; Toggle: Toggle }) {
  useLanguage();
  const [server, setServer] = useState<McpServer | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (isMobile()) return;
    void mcpServer()
      .then(setServer)
      .catch(() => setServer(null));
  }, []);

  if (!server) return null;

  const change = (next: Promise<McpServer>) => {
    setError(null);
    void next.then(setServer).catch((failed) => setError(errorText(failed)));
  };

  const copy = (text: string) =>
    void copyGenerated(text)
      .then(() => toast(copiedText('text', getSettings().clipboardClear)))
      .catch(toastError);

  const label = t('KI-Assistenten (MCP)');
  const token = server.enabled ? server.token : null;
  return (
    <>
      <Row
        label={label}
        description={
          <>
            {t(
              'Programme wie Claude Desktop oder Claude Code können über das Model Context Protocol im Tresor suchen und Passwörter erzeugen. Benutzernamen, Passwörter und Codes bekommen sie nur, wenn du jedes Mal zustimmst, ebenso fürs Anlegen und Ändern. Nur auf diesem Computer erreichbar.',
            )}
            {server.enabled && server.problem && (
              <>
                <br />
                <span className="form-error">{server.problem}</span>
              </>
            )}
            {error && (
              <>
                <br />
                <span className="form-error">{error}</span>
              </>
            )}
          </>
        }
      >
        <Toggle
          label={label}
          checked={server.enabled}
          onChange={(enabled) => change(setMcpServer(enabled))}
        />
      </Row>
      {token && (
        <>
          <Row
            label={t('Token')}
            description={t('Adresse: {url}. Wer den Token hat, kann Anfragen stellen.', {
              url: server.url,
            })}
          >
            <Button size="sm" onClick={() => copy(token)}>
              {t('Kopieren')}
            </Button>
            <Button size="sm" variant="ghost" onClick={() => change(renewMcpServer())}>
              {t('Neuer Token')}
            </Button>
          </Row>
          {server.command && (
            <Row
              label={t('Für Claude Desktop')}
              description={
                <>
                  {t('Startet UwULock als Brücke über stdio. UwULock muss dabei laufen:')}
                  <br />
                  <code className="ssh-agent-line">{stdioConfig(server.command)}</code>
                </>
              }
            >
              <Button
                size="sm"
                variant="ghost"
                onClick={() => copy(stdioConfig(server.command ?? ''))}
              >
                {t('Kopieren')}
              </Button>
            </Row>
          )}
          <Row
            label={t('Über HTTP')}
            description={
              <>
                {t('Für Programme, die eine Adresse mit Header verbinden. Enthält den Token:')}
                <br />
                <code className="ssh-agent-line">{httpConfig(server.url, '…')}</code>
              </>
            }
          >
            <Button size="sm" variant="ghost" onClick={() => copy(httpConfig(server.url, token))}>
              {t('Kopieren')}
            </Button>
          </Row>
        </>
      )}
    </>
  );
}
