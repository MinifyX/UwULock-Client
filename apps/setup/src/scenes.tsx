import { Nyu, NyuScene } from '@uwusuite/design';

// The installer's Nyu: painted poses from @uwusuite/design, as tall as the stage (App.tsx).
const FILL = 'h-full w-auto';

/** Nyu waits, floating, while the setup works. */
export function WorkingScene() {
  return <Nyu pose="wartet" motion="bob" className={FILL} />;
}

export function GoodbyeScene() {
  return <NyuScene name="goodbye" className={FILL} />;
}

export function WelcomeScene() {
  return <NyuScene name="welcome" className={FILL} />;
}

export function DoneScene() {
  return <NyuScene name="done" motion="hop" className={FILL} />;
}

export function ErrorScene() {
  return <NyuScene name="loadError" className={FILL} />;
}

export function PuzzledScene() {
  return <NyuScene name="puzzled" className={FILL} />;
}
