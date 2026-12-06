/**
 * Canary items ("Köder-Einträge"): bait links and logins that are never filled
 * in automatically. When someone opens or uses one, the server raises a
 * security notice. Listed, made and deleted here.
 */

import { Button, Icon, IconButton, ICONS } from '@uwusuite/design';
import { useCallback, useEffect, useState } from 'react';
import { copyGenerated, type ItemSummary } from '../lib/api';
import { errorText, toastError } from '../lib/errors';
import { when } from '../lib/format';
import { t, useLanguage } from '../lib/i18n';
import { toast } from '../lib/toast';
import { canaries, createCanary, deleteCanary, type Canary, type CanaryKind } from '../lib/uwu';
import { Modal } from './Modal';
import { NyuBusy } from './nyu/stage';

export const canaryValue = (c: Canary) => c.url ?? c.email ?? '';

export const canaryKindLabel = (kind: CanaryKind) =>
  kind === 'link' ? t('Köder-Link') : t('Köder-Login');

export async function copyCanary(c: Canary) {
  try {
    await copyGenerated(canaryValue(c));
    toast(t('Kopiert ✧'));
  } catch (e) {
    toastError(e);
  }
}

export function canaryDetails(c: Canary): string {
  return [
    canaryKindLabel(c.type),
    c.hits === 0 ? t('Noch nie benutzt') : t('{n}× benutzt', { n: c.hits }),
    c.lastHit ? t('zuletzt {when}', { when: when(c.lastHit) ?? '' }) : null,
  ]
    .filter(Boolean)
    .join(' · ');
}

export function CanaryDialog({
  items,
  onClose,
  onOpenItem,
}: {
  items: ItemSummary[];
  onClose: () => void;
  onOpenItem: (id: string) => void;
}) {
  useLanguage();
  const [list, setList] = useState<Canary[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [kind, setKind] = useState<CanaryKind>('link');
  const [name, setName] = useState('');
  const [username, setUsername] = useState('');
  const [busy, setBusy] = useState(false);
  const [deleting, setDeleting] = useState<Canary | null>(null);

  const load = useCallback(async () => {
    try {
      setList(await canaries());
      setError(null);
    } catch (e) {
      setError(errorText(e));
      setList([]);
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  const act = async (what: () => Promise<unknown>, done?: string) => {
    setBusy(true);
    try {
      await what();
      if (done) toast(done);
      await load();
    } catch (e) {
      toastError(e);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal
      title={t('Köder-Einträge')}
      size="wide"
      onCancel={onClose}
      footer={
        <>
          <span className="spacer" />
          <Button onClick={onClose}>{t('Schließen')}</Button>
        </>
      }
    >
      <div className="extras-scroll">
        {error && (
          <p className="notice" data-tone="error">
            {error}
          </p>
        )}
        {list === null && !error && <NyuBusy label={t('Einen Moment …')} />}
        {list && (
          <div className="extras-form">
            <p className="muted small">
              {t(
                'Köder-Einträge werden nie automatisch ausgefüllt. Benutzt sie jemand, meldet der Server einen Sicherheitshinweis.',
              )}
            </p>
            <form
              className="editor-row phone:flex-col phone:items-stretch"
              onSubmit={(event) => {
                event.preventDefault();
                void act(async () => {
                  await createCanary(
                    kind,
                    name.trim(),
                    kind === 'link' ? username.trim() || null : null,
                  );
                  setName('');
                  setUsername('');
                }, t('Köder angelegt ✧'));
              }}
            >
              <label className="field">
                <span>{t('Art')}</span>
                <select value={kind} onChange={(e) => setKind(e.target.value as CanaryKind)}>
                  <option value="link">{t('Köder-Link')}</option>
                  <option value="login">{t('Köder-Login')}</option>
                </select>
              </label>
              <label className="field">
                <span>{t('Name des Eintrags')}</span>
                <input
                  type="text"
                  value={name}
                  required
                  maxLength={200}
                  onChange={(e) => setName(e.target.value)}
                />
              </label>
              {kind === 'link' && (
                <label className="field">
                  <span>{t('Benutzername (optional)')}</span>
                  <input
                    type="text"
                    value={username}
                    spellCheck={false}
                    onChange={(e) => setUsername(e.target.value)}
                  />
                </label>
              )}
              <Button
                type="submit"
                variant="primary"
                icon={ICONS.add}
                disabled={busy || !name.trim()}
              >
                {t('Neuer Köder')}
              </Button>
            </form>
            {list.length === 0 && <p className="muted">{t('Noch keine Köder-Einträge.')}</p>}
            <ul className="extras-list">
              {list.map((c) => {
                const item = c.itemId ? items.find((i) => i.id === c.itemId) : undefined;
                return (
                  <li key={c.id} className="extras-row phone:flex-wrap">
                    <Icon icon={ICONS.warning} size="sm" className="shrink-0 text-muted" />
                    <span className="extras-row-text phone:basis-[calc(100%-2.5rem)]">
                      <span className="item-name mono">{canaryValue(c)}</span>
                      <span className="item-sub">{canaryDetails(c)}</span>
                      {item ? (
                        <button
                          type="button"
                          className="link-button small"
                          onClick={() => onOpenItem(item.id)}
                        >
                          <Icon icon={ICONS.link} size="xs" />
                          {item.name || t('(ohne Namen)')}
                        </button>
                      ) : (
                        c.itemName && <span className="item-sub">{c.itemName}</span>
                      )}
                    </span>
                    <IconButton
                      icon={ICONS.copy}
                      label={t('{email} kopieren', { email: canaryValue(c) })}
                      size="sm"
                      className="phone:ml-auto"
                      onClick={() => void copyCanary(c)}
                    />
                    <IconButton
                      icon={ICONS.delete}
                      label={t('{email} löschen', { email: canaryValue(c) })}
                      size="sm"
                      disabled={busy}
                      onClick={() => setDeleting(c)}
                    />
                  </li>
                );
              })}
            </ul>
          </div>
        )}
      </div>
      {deleting && (
        <Modal
          title={t('Köder löschen?')}
          tone="warning"
          size="small"
          onCancel={() => setDeleting(null)}
          footer={
            <>
              <span className="spacer" />
              <Button
                variant="danger"
                data-secondary
                onClick={() => {
                  const id = deleting.id;
                  setDeleting(null);
                  void act(() => deleteCanary(id), t('Gelöscht.'));
                }}
              >
                {t('Löschen')}
              </Button>
              <Button variant="primary" data-autofocus onClick={() => setDeleting(null)}>
                {t('Abbrechen')}
              </Button>
            </>
          }
        >
          <p className="dialog-lead">{deleteText(deleting)}</p>
        </Modal>
      )}
    </Modal>
  );
}

export const deleteText = (c: Canary) =>
  t('{email} meldet danach nichts mehr. Der zugehörige Eintrag kommt auch in den Papierkorb.', {
    email: canaryValue(c),
  });
