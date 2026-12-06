import { Button, IconButton, ICONS, Segmented } from '@uwusuite/design';
import { useEffect, useState } from 'react';
import { t } from '../../shared/i18n';
import type { Canary, CanaryKind } from '../../shared/protocol';
import { canaries, copyText, createCanary, deleteCanary } from '../api';
import { errorText, toast, toastError, when, WIDE_SEGMENTED } from '../lib';
import { BackBar } from './Detail';

/**
 * Honeypot canaries (Köder-Einträge): a bait link or a login with a trap address, each kept as
 * an item that is never filled in. Whoever uses one makes the server raise a security notice.
 */
export function CanariesView({ onBack }: { onBack: () => void }) {
  const [list, setList] = useState<Canary[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [kind, setKind] = useState<CanaryKind>('link');
  const [name, setName] = useState('');
  const [username, setUsername] = useState('');
  const [busy, setBusy] = useState(false);

  const load = () => canaries().then(setList, (e) => setError(errorText(e)));
  useEffect(() => void load(), []);

  const create = async () => {
    setBusy(true);
    setError(null);
    try {
      const created = await createCanary(kind, name, kind === 'link' ? username : null);
      setList((found) => [created, ...(found ?? [])]);
      setName('');
      setUsername('');
      toast(t('Köder angelegt'));
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const remove = async (canary: Canary) => {
    if (
      !window.confirm(
        t('Diesen Köder löschen? Sein Eintrag kommt in den Papierkorb.') +
          (canary.itemName ? ` (${canary.itemName})` : ''),
      )
    )
      return;
    try {
      await deleteCanary(canary.id);
      setList((found) => (found ?? []).filter((c) => c.id !== canary.id));
      toast(t('Köder gelöscht'));
    } catch (e) {
      toastError(e);
    }
  };

  const copy = async (value: string) => {
    try {
      await copyText(value);
      toast(`${t('Kopiert')} ✧`);
    } catch (e) {
      toastError(e);
    }
  };

  return (
    <div className="popup-scroll">
      <BackBar onBack={onBack} />
      <h2 className="card-title">{t('Köder-Einträge')}</h2>
      <p className="notice">
        {t(
          'Köder-Einträge werden nie automatisch ausgefüllt. Benutzt sie jemand, meldet dein Server einen Sicherheitshinweis.',
        )}
      </p>

      <div className="setting-list">
        <Segmented
          className={WIDE_SEGMENTED}
          label={t('Art')}
          value={kind}
          onChange={setKind}
          options={[
            { value: 'link' as const, label: t('Köder-Link') },
            { value: 'login' as const, label: t('Köder-Login') },
          ]}
        />
        <label className="field">
          <span>{t('Name')}</span>
          <input value={name} onChange={(e) => setName(e.target.value)} autoComplete="off" />
        </label>
        {kind === 'link' && (
          <label className="field">
            <span>{t('Benutzername (freiwillig)')}</span>
            <input
              value={username}
              onChange={(e) => setUsername(e.target.value)}
              spellCheck={false}
              autoComplete="off"
            />
          </label>
        )}
        {error && <p className="form-error">{error}</p>}
        <div className="form-actions">
          <span className="spacer" />
          <Button
            variant="primary"
            size="sm"
            icon={ICONS.add}
            busy={busy}
            onClick={() => void create()}
          >
            {busy ? t('Legt an …') : t('Neuer Köder')}
          </Button>
        </div>
      </div>

      {!list && !error && <div aria-busy />}
      {list?.length === 0 && <p className="empty-line">{t('Noch keine Köder.')}</p>}
      {list && list.length > 0 && (
        <ul className="item-list plain">
          {list.map((canary) => {
            const value = canary.type === 'link' ? canary.url : canary.email;
            const lastHit = when(canary.lastHit);
            return (
              <li key={canary.id} className="item-row file-request-row">
                <span className="item-text">
                  <span className="item-name">
                    {canary.itemName ?? t('(ohne Eintrag)')} ·{' '}
                    {canary.type === 'link' ? t('Köder-Link') : t('Köder-Login')}
                  </span>
                  <span className="item-sub mono">{value}</span>
                  <span className="item-sub">
                    {t('{n} Zugriffe', { n: canary.hits })}
                    {lastHit && ` · ${t('zuletzt {date}', { date: lastHit })}`}
                  </span>
                </span>
                <span className="detail-actions">
                  {value && (
                    <IconButton
                      icon={ICONS.copy}
                      size="sm"
                      label={t('Kopieren')}
                      onClick={() => void copy(value)}
                    />
                  )}
                  <IconButton
                    icon={ICONS.delete}
                    size="sm"
                    label={t('Löschen')}
                    onClick={() => void remove(canary)}
                  />
                </span>
              </li>
            );
          })}
        </ul>
      )}
    </div>
  );
}
