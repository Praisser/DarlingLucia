import { useEffect, useRef, useState } from 'react';

export type SaveStatus = 'idle' | 'saving' | 'saved' | 'error';

export function useDebouncedSave<T>(
  value: T | null,
  saveFn: (val: T) => Promise<void>,
  delayMs = 250,
): SaveStatus {
  const [status, setStatus] = useState<SaveStatus>('idle');
  const firstRun = useRef(true);
  const timer = useRef<number | null>(null);
  const saveRef = useRef(saveFn);
  saveRef.current = saveFn;

  useEffect(() => {
    if (value === null) return;
    if (firstRun.current) {
      firstRun.current = false;
      return;
    }
    setStatus('saving');
    if (timer.current !== null) window.clearTimeout(timer.current);
    timer.current = window.setTimeout(async () => {
      try {
        await saveRef.current(value);
        setStatus('saved');
      } catch {
        setStatus('error');
      }
    }, delayMs);

    return () => {
      if (timer.current !== null) window.clearTimeout(timer.current);
    };
  }, [value, delayMs]);

  return status;
}
