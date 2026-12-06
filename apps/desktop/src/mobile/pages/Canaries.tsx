/**
 * Canary items ("Köder-Einträge") on a phone or iPad: bait links and logins
 * that are never filled in; when someone uses one the server raises a security
 * notice. Tapping copies, swiping or a long press deletes, "+" makes one. The
 * logic is the desktop's `CanaryDialog`.
 */

import {
  ContextMenu,
  Fab,
  haptic,
  ICONS,
  ListRow,
  ListSection,
  NavButton,
  SwipeRow,
  useLongPress,
  type ContextMenuEntry,
} from '@uwusuite/design';
import { useEffect, useState } from 'react';
import { useBackLayer } from '../../lib/backStack';
import { errorText, toastError } from '../../lib/errors';
import { when } from '../../lib/format';
import { t, useLanguage } from '../../lib/i18n';
import { note } from '../../lib/toast';
import {
  canaries,
  canaryHits,
  createCanary,
  deleteCanary,
  has,
  useUwu,
  type Canary,
  type CanaryHit,
  type CanaryKind,
  type CanaryList,
} from '../../lib/uwu';
import {
  canaryDetails,
  canaryUsage,
  canaryValue,
  copyCanary,
  deleteText,
  hitDetails,
  hitEventLabel,
} from '../../components/CanaryDialog';
import { useMobile } from '../state';
import { EditSurface, Empty, FieldInput, Page, Segmented, ShortSheet, useConfirm } from '../ui';
import { listStore, useEditing, useListStore } from './Sends';

export const canaryStore = listStore<CanaryList>(canaries);

export function CanariesPage() {
  useLanguage();
  const { ios, ipad, android } = useMobile();
  const uwu = useUwu();
  const { value, error } = useListStore(canaryStore);
  const editor = useEditing<null>();
  const confirm = useConfirm();
  const [busy, setBusy] = useState(false);
  const [hitsOf, setHitsOf] = useState<Canary | null>(null);
  const available = has(uwu, 'honeypot');

  const remove = (c: Canary) =>
    confirm.ask({
      title: t('Köder löschen?'),
      text: deleteText(c),
      confirm: t('Löschen'),
      run: () =>
        void (async () => {
          setBusy(true);
          try {
            await deleteCanary(c.id);
            haptic('success');
            note(t('Gelöscht.'), { tone: 'success' });
            await canaryStore.load();
          } catch (e) {
            toastError(e);
          } finally {
            setBusy(false);
          }
        })(),
    });

  const list = value?.data ?? [];
  const full = value?.limit != null && list.length >= value.limit;
  const add = () =>
    full ? note(t('Alle Köder sind vergeben. Lösch erst einen.')) : editor.open(null);

  return (
    <>
      <Page
        title={t('Köder-Einträge')}
        largeTitle
        onRefresh={available ? () => canaryStore.load() : undefined}
        trailing={
          available &&
          (ios || ipad) && <NavButton label={t('Neuer Köder')} icon={ICONS.add} onClick={add} />
        }
      >
        {!available ? (
          <Empty title={t('Keine Köder-Einträge')}>
            {t('Dieser Server bietet keine Köder-Einträge an.')}
          </Empty>
        ) : (
          <>
            {error && <p className="m-error">{error}</p>}
            <ListSection
              footer={[
                t(
                  'Köder-Einträge werden nie automatisch ausgefüllt. Benutzt sie jemand, meldet der Server einen Sicherheitshinweis.',
                ),
                canaryUsage(list.length, value?.limit ?? null),
              ]
                .filter(Boolean)
                .join(' ')}
            >
              {value && list.length === 0 ? (
                <Empty title={t('Noch keine Köder-Einträge.')}>
                  {t('Tipp auf + für einen neuen.')}
                </Empty>
              ) : (
                list.map((c) => (
                  <CanaryRow
                    key={c.id}
                    canary={c}
                    busy={busy}
                    onDelete={() => remove(c)}
                    onHits={() => setHitsOf(c)}
                  />
                ))
              )}
            </ListSection>
          </>
        )}
      </Page>
      {android && available && <Fab label={t('Neuer Köder')} icon={ICONS.add} onClick={add} />}
      {confirm.element}
      <ShortSheet
        open={hitsOf !== null}
        onClose={() => setHitsOf(null)}
        title={t('Treffer auf {email}', { email: hitsOf ? canaryValue(hitsOf) : '' })}
      >
        {hitsOf && <CanaryHits key={hitsOf.id} id={hitsOf.id} />}
      </ShortSheet>
      {editor.editing && (
        <NewCanary key={editor.editing.n} open={editor.editing.open} onClose={editor.close} />
      )}
    </>
  );
}

function CanaryRow({
  canary,
  busy,
  onDelete,
  onHits,
}: {
  canary: Canary;
  busy: boolean;
  onDelete: () => void;
  onHits: () => void;
}) {
  useLanguage();
  const [menu, setMenu] = useState<{ x: number; y: number } | null>(null);
  const longPress = useLongPress((point) => setMenu({ x: point.x, y: point.y }));
  useBackLayer(menu !== null, () => setMenu(null));
  const value = canaryValue(canary);

  const entries: ContextMenuEntry[] = [
    { label: t('Kopieren'), icon: ICONS.copy, onSelect: () => void copyCanary(canary) },
    { label: t('Treffer'), icon: ICONS.history, onSelect: onHits },
    'separator',
    { label: t('Löschen'), icon: ICONS.delete, danger: true, onSelect: onDelete },
  ];
  const subtitle = [canaryDetails(canary), canary.itemName].filter(Boolean).join(' · ');

  return (
    <>
      <SwipeRow
        trailing={[{ label: t('Löschen'), icon: ICONS.delete, tone: 'danger', onSelect: onDelete }]}
      >
        <ListRow
          className={busy ? 'm-off' : undefined}
          title={value}
          mono
          subtitle={subtitle}
          onCopy={() => void copyCanary(canary)}
          longPress={longPress}
        />
      </SwipeRow>
      <ContextMenu
        open={menu !== null}
        onClose={() => setMenu(null)}
        at={menu ?? undefined}
        label={t('Aktionen für {name}', { name: value })}
        items={entries}
      />
    </>
  );
}

/** The newest hits on one canary. */
function CanaryHits({ id }: { id: string }) {
  useLanguage();
  const [hits, setHits] = useState<CanaryHit[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    canaryHits(id).then(setHits, (e) => setError(errorText(e)));
  }, [id]);
  if (error) return <p className="m-error">{error}</p>;
  return (
    <ListSection>
      {hits === null ? (
        <ListRow title={t('Einen Moment …')} />
      ) : hits.length === 0 ? (
        <Empty title={t('Noch keine Treffer.')} />
      ) : (
        hits.map((h) => (
          <ListRow
            key={h.id}
            title={hitEventLabel(h.event)}
            value={h.date ? (when(h.date) ?? undefined) : undefined}
            subtitle={[hitDetails(h), h.userAgent].filter(Boolean).join(' · ')}
            wrap
          />
        ))
      )}
    </ListSection>
  );
}

function NewCanary({ open, onClose }: { open: boolean; onClose: () => void }) {
  useLanguage();
  const [kind, setKind] = useState<CanaryKind>('link');
  const [name, setName] = useState('');
  const [username, setUsername] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const create = async () => {
    setBusy(true);
    setError(null);
    try {
      await createCanary(kind, name.trim(), kind === 'link' ? username.trim() || null : null);
      haptic('success');
      await canaryStore.load();
      onClose();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <EditSurface
      open={open}
      onClose={onClose}
      title={t('Neuer Köder')}
      dirty={Boolean(name || username)}
      action={{
        label: busy ? t('Erstellt …') : t('Erstellen'),
        onClick: () => void create(),
        disabled: busy || !name.trim(),
      }}
    >
      {error && (
        <p className="m-error" role="alert">
          {error}
        </p>
      )}
      <Segmented
        label={t('Art')}
        value={kind}
        onChange={setKind}
        options={[
          { value: 'link', label: t('Köder-Link') },
          { value: 'login', label: t('Köder-Login') },
        ]}
      />
      <ListSection
        footer={
          kind === 'link'
            ? t('Den Link legst du irgendwo als Köder aus. Öffnet ihn jemand, merkt es der Server.')
            : t(
                'Ein Login für diesen Server mit einer Köder-Mailadresse. Probiert ihn jemand aus, merkt es der Server.',
              )
        }
      >
        <FieldInput
          label={t('Name des Eintrags')}
          value={name}
          maxLength={200}
          onChange={setName}
        />
        {kind === 'link' && (
          <FieldInput
            label={t('Benutzername (optional)')}
            value={username}
            onChange={setUsername}
          />
        )}
      </ListSection>
    </EditSurface>
  );
}
