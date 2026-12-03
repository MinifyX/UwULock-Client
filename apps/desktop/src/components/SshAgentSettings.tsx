import { Button } from '@uwusuite/design';
import { useEffect, useState, type ReactElement, type ReactNode } from 'react';
import { copyGenerated } from '../lib/api';
import { errorText } from '../lib/errors';
import { t, useLanguage } from '../lib/i18n';
import {
  onSshAgentRequest,
  setSshAgent,
  sshAgentRevoke,
  sshAgentStatus,
  sshAgentWriteConfig,
  type SshAgentSettings as Settings,
  type SshAgentStatus,
} from '../lib/sshAgent';
import { toast } from '../lib/toast';

type Row = (props: { label: string; description?: ReactNode; children: ReactNode }) => ReactElement;
type Toggle = (props: {
  label: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
}) => ReactElement;

/**
 * UwULock's SSH agent (docs/ssh-agent.md): the switch, the line for a
 * terminal, SSH_AUTH_SOCK for every program, forwarding, which keys are
 * offered, the running grants, and the ssh config from UwUSSH's hosts.
 * Computers only.
 */
export function SshAgentSettings({ Row, Toggle }: { Row: Row; Toggle: Toggle }) {
  useLanguage();
  const [status, setStatus] = useState<SshAgentStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    const load = () =>
      void sshAgentStatus()
        .then(setStatus)
        .catch(() => setStatus(null));
    load();
    const stop = onSshAgentRequest(load);
    return () => void stop.then((unlisten) => unlisten());
  }, []);

  if (!status || status.platform === 'none') return null;

  const run = (work: Promise<SshAgentStatus>, done?: string) => {
    setError(null);
    setBusy(true);
    void work
      .then((next) => {
        setStatus(next);
        if (done) toast(done);
      })
      .catch((failed) => setError(errorText(failed)))
      .finally(() => setBusy(false));
  };
  const change = (next: Partial<Settings>) => run(setSshAgent({ ...status.settings, ...next }));
  const offer = (fingerprint: string, offered: boolean) =>
    change({
      hidden: offered
        ? status.settings.hidden.filter((fp) => fp !== fingerprint)
        : [...status.settings.hidden, fingerprint],
    });
  const copy = (text: string) =>
    void copyGenerated(text)
      .then(() => toast(t('Kopiert')))
      .catch((failed) => setError(errorText(failed)));

  const on = status.settings.enabled;
  const problem = on && status.problem ? status.problem : null;

  return (
    <>
      <Row
        label={t('SSH-Agent')}
        description={
          <>
            {t(
              'ssh, git und Programme wie Claude Code nutzen die SSH-Schlüssel aus dem Tresor. Der private Schlüssel verlässt UwULock nie, und jede Nutzung fragt dich.',
            )}
            {problem && (
              <>
                <br />
                <span className="form-error">{problem}</span>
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
        <Toggle label={t('SSH-Agent')} checked={on} onChange={(enabled) => change({ enabled })} />
      </Row>

      {on && status.shell && (
        <Row
          label={t('Im Terminal')}
          description={
            <>
              {t('Diese Zeile in die Shell oder ihre Startdatei (.bashrc, .zshrc …):')}
              <br />
              <code className="ssh-agent-line">{status.shell}</code>
            </>
          }
        >
          <Button size="sm" variant="ghost" onClick={() => copy(status.shell ?? '')}>
            {t('Kopieren')}
          </Button>
        </Row>
      )}

      {on && status.environmentTarget && (
        <Row
          label={t('Für alle Programme')}
          description={t(
            'Setzt SSH_AUTH_SOCK für alles, was du startest ({target}). Gilt ab der nächsten Anmeldung am Computer.',
            { target: status.environmentTarget },
          )}
        >
          <Toggle
            label={t('Für alle Programme')}
            checked={status.settings.environment}
            onChange={(environment) => change({ environment })}
          />
        </Row>
      )}

      {on && (
        <Row
          label={t('Weitergeleitete Agents (ssh -A)')}
          description={t(
            'Anfragen von anderen Rechnern, an die du mit ssh -A verbunden bist. Jede fragt einzeln und mit Warnung.',
          )}
        >
          <Toggle
            label={t('Weitergeleitete Agents (ssh -A)')}
            checked={status.settings.forwarding}
            onChange={(forwarding) => change({ forwarding })}
          />
        </Row>
      )}

      {on && (status.locked || status.keys.length === 0) && (
        <Row
          label={t('Angebotene Schlüssel')}
          description={
            status.locked
              ? t('Entsperre den Tresor, um die Schlüssel zu sehen.')
              : t('Im Tresor ist noch kein SSH-Schlüssel.')
          }
        >
          <span />
        </Row>
      )}

      {on &&
        !status.locked &&
        status.keys.map((key) => (
          <Row
            key={key.fingerprint}
            label={key.name || key.fingerprint}
            description={
              <>
                <code>{key.fingerprint}</code>
                {' · '}
                {key.source === 'uwussh' ? t('aus UwUSSH') : t('aus dem Tresor')}
              </>
            }
          >
            <Toggle
              label={t('{name} im SSH-Agent anbieten', { name: key.name || key.fingerprint })}
              checked={key.offered}
              onChange={(offered) => offer(key.fingerprint, offered)}
            />
          </Row>
        ))}

      {on &&
        status.grants.map((grant) => (
          <Row
            key={grant.id}
            label={`${grant.keyName} → ${grant.target}`}
            description={t('Erlaubt für {client}, noch {minutes} Min.', {
              client: grant.client || t('ein Programm'),
              minutes: String(grant.minutesLeft),
            })}
          >
            <Button size="sm" variant="ghost" onClick={() => run(sshAgentRevoke(grant.id))}>
              {t('Widerrufen')}
            </Button>
          </Row>
        ))}

      {on && status.config && (
        <Row
          label={t('SSH-Config aus UwUSSH')}
          description={
            <>
              {t(
                '{count} Hosts aus UwUSSH als {path}. Danach reicht „ssh Name“, auch für Claude Code. Nur öffentliche Daten.',
                { count: String(status.config.hosts), path: status.config.path },
              )}
              <br />
              {status.config.included
                ? t('In ~/.ssh/config eingebunden.')
                : t('Noch nicht in ~/.ssh/config eingebunden: {line}', {
                    line: status.config.includeLine,
                  })}
            </>
          }
        >
          <div className="ssh-agent-actions">
            <Button
              size="sm"
              variant="ghost"
              busy={busy}
              onClick={() => run(sshAgentWriteConfig(false), t('SSH-Config geschrieben'))}
            >
              {status.config.written ? t('Neu schreiben') : t('Schreiben')}
            </Button>
            {!status.config.included && (
              <Button
                size="sm"
                busy={busy}
                onClick={() => run(sshAgentWriteConfig(true), t('SSH-Config geschrieben'))}
              >
                {t('Schreiben und einbinden')}
              </Button>
            )}
          </div>
        </Row>
      )}
    </>
  );
}
