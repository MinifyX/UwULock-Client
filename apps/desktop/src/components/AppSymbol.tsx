import symbol from '../../../../brand/uwulock-symbol.svg';

/** UwULock's sticker, the app icon's symbol, for the Wordmark (title bar, about). Decorative. */
export function AppSymbol() {
  return <img src={symbol} alt="" className="h-[1.3em] w-auto" draggable={false} />;
}
