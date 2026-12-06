/**
 * The `status` of an `UploadButton` that only flashes: `done` or `error` show
 * for a moment and then fall back to `idle`. While the app works on the file,
 * pass `uploading` to the button instead.
 */

import type { UploadStatus } from '@uwusuite/design';
import { useCallback, useEffect, useRef, useState } from 'react';

export function useUploadFlash() {
  const [status, setStatus] = useState<UploadStatus>('idle');
  const timer = useRef<ReturnType<typeof setTimeout>>();
  useEffect(() => () => clearTimeout(timer.current), []);
  const flash = useCallback((next: 'done' | 'error') => {
    clearTimeout(timer.current);
    setStatus(next);
    timer.current = setTimeout(() => setStatus('idle'), 2500);
  }, []);
  return [status, flash] as const;
}
