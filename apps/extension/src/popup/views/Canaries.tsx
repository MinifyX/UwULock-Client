import { Button, Dialog, IconButton, ICONS, Segmented } from '@uwusuite/design';
import { useEffect, useState } from 'react';
import { N_, t } from '../../shared/i18n';
import type { Canary, CanaryHit, CanaryKind, CanaryList } from '../../shared/protocol';
import { canaries, canaryHits, copyText, createCanary, deleteCanary } from '../api';
import { errorText, toast, toastError, when, WIDE_SEGMENTED } from '../lib';
import { BackBar } from './Detail';

/**
 * Honeypot canaries (Köder-Einträge): a bait link or a login with a trap address, each kept as
 * an item that is never filled in. Whoever uses one makes the server raise a security notice.
 */
const HIT_EVENTS: Record<string, string> = {
  opened: N_('Link geöffnet'),
  submitted: N_('Anmeldung abgeschickt'),
  login: N_('Anmeldeversuch'),
};

/** One hit in a line: address, place, the name typed, and whether the address was blocked. */
function hitDetails(hit: CanaryHit): string {
  return [
    hit.ip,
    hit.place,
    hit.username && t('als {name}', { name: hit.username }),
    hit.blocked ? t('Adresse gesperrt') : hit.spared ? t('nicht gesperrt (deine Adresse)') : null,
  ]
    .filter(Boolean)
    .join(' · ');
}

/** The newest hits on one canary, loaded when its row is opened. */
function CanaryHits({ id }: { id: string }) {
  const [hits, setHits] = useState<CanaryHit[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => void canaryHits(id).then(setHits, (e) => setError(errorText(e))), [id]);
  if (error) return <p className="form-error">{error}</p>;
  if (!hits) return <div aria-busy />;
  if (!hits.length) return <p className="empty-line">{t('Noch keine Treffer.')}</p>;
  return (
    <ul className="item-list plain canary-hits">
      {hits.map((hit) => (
        <li key={hit.id} className="item-row">
          <span className="item-text">
            <span className="item-name">
              {t(HIT_EVENTS[hit.event] ?? 'Anmeldeversuch')}
              {hit.date && ` · ${when(hit.date)}`}
            </span>
            <span className="item-sub">{hitDetails(hit)}</span>
          </span>
        </li>
      ))}
    </ul>
  );
}

export function CanariesView({ onBack }: { onBack: () => void }) {
  const [canaryList, setCanaryList] = useState<CanaryList | null>(null);
  const list = canaryList?.data ?? null;
  const setList = (change: (found: Canary[] | null) => Canary[]) =>
    setCanaryList((found) => ({ data: change(found?.data ?? null), limit: found?.limit ?? null }));
  const limit = canaryList?.limit ?? null;
  const full = limit !== null && (list?.length ?? 0) >= limit;
  const [open, setOpen] = useState<string | null>(null);
  const [asking, setAsking] = useState<Canary | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [kind, setKind] = useState<CanaryKind>('link');
  const [name, setName] = useState('');
  const [username, setUsername] = useState('');
  const [busy, setBusy] = useState(false);

  const load = () => canaries().then(setCanaryList, (e) => setError(errorText(e)));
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
    setAsking(null);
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
            disabled={full}
            onClick={() => void create()}
          >
            {busy ? t('Legt an …') : t('Neuer Köder')}
          </Button>
        </div>
        {full && <p className="notice">{t('Alle Köder sind vergeben. Lösch erst einen.')}</p>}
      </div>

      {list && limit !== null && (
        <p className="item-sub">
          {t('{used} von {limit} Ködern benutzt', { used: list.length, limit })}
        </p>
      )}
      {!list && !error && <div aria-busy />}
      {list?.length === 0 && <p className="empty-line">{t('Noch keine Köder.')}</p>}
      {list && list.length > 0 && (
        <ul className="item-list plain">
          {list.map((canary) => {
            const value = canary.type === 'link' ? canary.url : canary.email;
            const lastHit = when(canary.lastHit);
            return (
              <li key={canary.id}>
                <div className="item-row file-request-row">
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
                    <IconButton
                      icon={ICONS.history}
                      size="sm"
                      label={t('Treffer')}
                      aria-expanded={open === canary.id}
                      onClick={() => setOpen((id) => (id === canary.id ? null : canary.id))}
                    />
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
                      onClick={() => setAsking(canary)}
                    />
                  </span>
                </div>
                {open === canary.id && <CanaryHits id={canary.id} />}
              </li>
            );
          })}
        </ul>
      )}

      <Dialog
        open={asking !== null}
        onClose={() => setAsking(null)}
        title={t('Köder löschen')}
        width="sm"
        tone="warning"
        footer={
          <>
            <Button size="sm" onClick={() => setAsking(null)}>
              {t('Abbrechen')}
            </Button>
            <Button
              variant="danger"
              size="sm"
              icon={ICONS.delete}
              onClick={() => asking && void remove(asking)}
            >
              {t('Löschen')}
            </Button>
          </>
        }
      >
        <p className="m-0 px-6 pt-1 pb-5">
          {t('Diesen Köder löschen? Sein Eintrag kommt in den Papierkorb.')}
          {asking?.itemName ? ` (${asking.itemName})` : ''}
        </p>
      </Dialog>
    </div>
  );
}
