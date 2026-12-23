/**
 * Nyu's little appearances, as in UwUMail: one painted pose (about a second and
 * a half) in a corner of the window when something happens — an item saved,
 * a value copied, a Send shared. `playNyu()` from anywhere, `<NyuStage/>`
 * once per page shows it. They never take clicks, never move the layout, and
 * a new one replaces the one playing instead of queueing up.
 *
 * Reduced motion (the app's setting, or the system's where nothing says
 * otherwise): the frequent ones (copied, generated, unlocked) don't show at
 * all, the others show their key pose, still, for a moment.
 *
 * No words in here: the extension shows the same stage.
 */

import { Nyu, NyuBusy as SuiteNyuBusy, type NyuPose } from '@uwusuite/design';
import { useEffect, useSyncExternalStore } from 'react';

export type CameoName =
  /** An item was saved. */
  | 'saved'
  /** A value went to the clipboard. */
  | 'copied'
  /** An item went into the trash. */
  | 'trashed'
  /** A Send was made. */
  | 'shared'
  /** The vault opened. */
  | 'unlocked'
  /** The password check is done. */
  | 'checked'
  /** A password was generated. */
  | 'generated';

type Spec = {
  /** Milliseconds it plays with full movement. */
  duration: number;
  /** Shown still when motion is reduced (else not at all). */
  still: boolean;
  /** The same one doesn't come again before this many milliseconds. */
  cooldown: number;
};

export const CAMEOS: Record<CameoName, Spec> = {
  saved: { duration: 1500, still: true, cooldown: 0 },
  copied: { duration: 1200, still: false, cooldown: 6_000 },
  trashed: { duration: 1500, still: true, cooldown: 0 },
  shared: { duration: 1700, still: true, cooldown: 0 },
  unlocked: { duration: 1400, still: false, cooldown: 30_000 },
  checked: { duration: 1800, still: true, cooldown: 0 },
  generated: { duration: 1100, still: false, cooldown: 8_000 },
};

/** A still picture stays this long. */
export const STILL_DURATION = 1200;

export type Cameo = { name: CameoName; key: number; still: boolean; duration: number };

let current: Cameo | null = null;
let counter = 0;
let timer: ReturnType<typeof setTimeout> | undefined;
const last = new Map<CameoName, number>();
const listeners = new Set<() => void>();

function publish(next: Cameo | null) {
  current = next;
  for (const listener of listeners) listener();
}

/**
 * Whether animations are reduced right now: <html data-motion> ("reduced" or
 * "full", the app's setting resolved by @uwusuite/design; the extension says
 * "on" for always), else the system's.
 */
export function motionReduced(root: HTMLElement = document.documentElement): boolean {
  const set = root.dataset.motion;
  if (set === 'reduced') return true;
  if (set === 'full' || set === 'on') return false;
  return typeof window.matchMedia === 'function'
    ? window.matchMedia('(prefers-reduced-motion: reduce)').matches
    : false;
}

/**
 * Plays a cameo; answers what is playing now (null when it was skipped:
 * cooling down, or reduced motion and no still picture).
 */
export function playNyu(name: CameoName, now: number = Date.now()): Cameo | null {
  const spec = CAMEOS[name];
  const before = last.get(name);
  if (before !== undefined && now - before < spec.cooldown) return current;
  const still = motionReduced();
  if (still && !spec.still) return current;
  last.set(name, now);
  const cameo = {
    name,
    key: ++counter,
    still,
    duration: still ? STILL_DURATION : spec.duration,
  };
  clearTimeout(timer);
  publish(cameo);
  timer = setTimeout(() => publish(null), cameo.duration);
  return cameo;
}

/** For tests: forget what played. */
export function resetNyu() {
  clearTimeout(timer);
  last.clear();
  publish(null);
}

export function useCameo(): Cameo | null {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    () => current,
  );
}

// ── The cameos ────────────────────────────────────────────

// One painted pose each (docs/nyu.md in @uwusuite/design), moved as a whole.
const POSES: Record<CameoName, { pose: NyuPose; move: 'rise' | 'hop' }> = {
  saved: { pose: 'froh', move: 'hop' },
  copied: { pose: 'zwinkert', move: 'rise' },
  trashed: { pose: 'papierkorb', move: 'rise' },
  shared: { pose: 'verschickt', move: 'hop' },
  unlocked: { pose: 'schloss', move: 'hop' },
  checked: { pose: 'jubelt', move: 'hop' },
  generated: { pose: 'glitzer', move: 'rise' },
};

/** Where Nyu's cameos appear; once per page, anywhere in it (it is fixed). */
export function NyuStage() {
  const cameo = useCameo();
  // Gone with the page: nothing keeps playing after it unmounts.
  useEffect(() => () => clearTimeout(timer), []);
  if (!cameo) return null;
  const { pose, move } = POSES[cameo.name];
  return (
    <div
      key={cameo.key}
      className={cameo.still ? 'nyu-stage nyu-stage-still' : 'nyu-stage'}
      data-cameo={cameo.name}
      style={{ ['--nyu-cameo-ms' as string]: `${cameo.duration}ms` }}
      aria-hidden
    >
      <Nyu pose={pose} className={`nyu-c-${move}`} />
    </div>
  );
}

/** Waiting for something ("Einen Moment …"): the package's NyuBusy, at the size of a dialog line. */
export function NyuBusy({ label }: { label: string }) {
  return <SuiteNyuBusy label={label} size={56} className="py-2" />;
}
