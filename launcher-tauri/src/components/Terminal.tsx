import React, { useEffect, useMemo, useRef, useState } from 'react';
import { ChevronDown, ChevronUp, Copy, FolderOpen, Search, Terminal as TerminalIcon, Trash2 } from 'lucide-react';
import type { LogEntry } from '../types';

type Filter = 'ALL' | 'INFO' | 'WARN' | 'ERROR';

const LEVEL_TONE: Record<string, string> = {
  ERROR: 'text-rose-300',
  WARN: 'text-amber-300',
  INFO: 'text-zinc-300',
};

/// The session console docked under every page: the game's output line by
/// line while it runs (and the output of the SDK tools), with level filters,
/// search, copy and a follow mode that pauses when you scroll up.
export const Terminal: React.FC<{
  logs: LogEntry[];
  open: boolean;
  height: number;
  isRunning: boolean;
  logsDir?: string;
  onToggle: () => void;
  onResize: (h: number) => void;
  onClear: () => void;
  onToast: (msg: string) => void;
  onOpenFolder: (path: string) => void;
  /** On its own tab: always open, fills the space it is given. */
  page?: boolean;
}> = ({ logs, open, height, isRunning, logsDir, onToggle, onResize, onClear, onToast, onOpenFolder, page = false }) => {
  const [filter, setFilter] = useState<Filter>('ALL');
  const [query, setQuery] = useState('');
  const [follow, setFollow] = useState(true);
  const bodyRef = useRef<HTMLDivElement>(null);

  const counts = useMemo(() => {
    const c = { WARN: 0, ERROR: 0 };
    for (const l of logs) if (l.lvl === 'WARN' || l.lvl === 'ERROR') c[l.lvl] += 1;
    return c;
  }, [logs]);

  const shown = useMemo(() => {
    const q = query.trim().toLowerCase();
    return logs.filter((l) => (filter === 'ALL' || l.lvl === filter) && (!q || l.msg.toLowerCase().includes(q)));
  }, [logs, filter, query]);

  useEffect(() => {
    if (open && follow && bodyRef.current) bodyRef.current.scrollTop = bodyRef.current.scrollHeight;
  }, [shown, open, follow]);

  const onScroll = () => {
    const el = bodyRef.current;
    if (!el) return;
    const atBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 24;
    if (atBottom !== follow) setFollow(atBottom);
  };

  const startDrag = (e: React.PointerEvent) => {
    e.preventDefault();
    const startY = e.clientY;
    const startH = height;
    const move = (ev: PointerEvent) => {
      const max = Math.max(160, window.innerHeight * 0.7);
      onResize(Math.round(Math.min(max, Math.max(110, startH + (startY - ev.clientY)))));
    };
    const up = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
  };

  return (
    <div className={`acrylic rounded-xl overflow-hidden flex flex-col z-20 ${page ? 'flex-1 min-h-[220px]' : 'shrink-0 mx-3 sm:mx-6 mb-3'}`}>
      {open && !page && (
        <div
          onPointerDown={startDrag}
          className="h-1.5 cursor-ns-resize bg-white/[0.03] hover:bg-[#2DD4BF]/30 transition"
          title="Drag to resize"
        />
      )}
      <div className="flex items-center gap-2 px-3 py-1.5 flex-wrap">
        <button onClick={page ? undefined : onToggle} className="flex items-center gap-2 text-xs font-semibold text-white min-w-0">
          <TerminalIcon className="w-3.5 h-3.5 text-[#2DD4BF] shrink-0" />
          <span>Console</span>
          {isRunning && <span className="w-1.5 h-1.5 rounded-full bg-[#2DD4BF] animate-pulse" />}
          <span className="font-mono-num text-[10.5px] text-zinc-400 font-normal">{logs.length} lines</span>
          {counts.WARN > 0 && <span className="font-mono-num text-[10.5px] text-amber-300 font-normal">{counts.WARN} warn</span>}
          {counts.ERROR > 0 && <span className="font-mono-num text-[10.5px] text-rose-300 font-normal">{counts.ERROR} error</span>}
          {!page && (open ? <ChevronDown className="w-3.5 h-3.5 text-zinc-400" /> : <ChevronUp className="w-3.5 h-3.5 text-zinc-400" />)}
        </button>

        {open && (
          <div className="ml-auto flex items-center gap-1.5 flex-wrap">
            <div className="flex gap-0.5 p-0.5 rounded-md bg-[#0B0712]/65 border border-white/[0.07]">
              {(['ALL', 'INFO', 'WARN', 'ERROR'] as const).map((lv) => (
                <button
                  key={lv}
                  onClick={() => setFilter(lv)}
                  className={`px-1.5 py-0.5 rounded text-[10.5px] font-mono-num ${
                    filter === lv ? 'bg-white/[0.14] text-white' : 'text-zinc-400 hover:text-white'
                  }`}
                >
                  {lv}
                </button>
              ))}
            </div>
            <label className="flex items-center gap-1 px-1.5 py-0.5 rounded-md bg-[#0B0712]/65 border border-white/[0.07]">
              <Search className="w-3 h-3 text-zinc-500" />
              <input
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder="Find"
                className="bg-transparent outline-none text-[11px] text-zinc-200 w-20 sm:w-28"
              />
            </label>
            {!follow && (
              <button
                onClick={() => setFollow(true)}
                className="px-2 py-0.5 rounded-md bg-[#2DD4BF]/15 border border-[#2DD4BF]/35 text-[10.5px] text-[#2DD4BF]"
              >
                Follow
              </button>
            )}
            <button
              title="Copy the lines shown"
              onClick={() => {
                navigator.clipboard.writeText(shown.map((l) => `[${l.ts}] [${l.lvl}] ${l.msg}`).join('\n'));
                onToast(`Copied ${shown.length} lines`);
              }}
              className="p-1 rounded-md hover:bg-white/[0.10] text-zinc-300"
            >
              <Copy className="w-3.5 h-3.5" />
            </button>
            {logsDir && (
              <button title="Open the logs folder" onClick={() => onOpenFolder(logsDir)} className="p-1 rounded-md hover:bg-white/[0.10] text-zinc-300">
                <FolderOpen className="w-3.5 h-3.5" />
              </button>
            )}
            <button title="Clear the console" onClick={onClear} className="p-1 rounded-md hover:bg-white/[0.10] text-zinc-400">
              <Trash2 className="w-3.5 h-3.5" />
            </button>
          </div>
        )}
      </div>

      {open && (
        <div
          ref={bodyRef}
          onScroll={onScroll}
          style={page ? undefined : { height: `min(${height}px, 45vh)` }}
          className={`${page ? 'flex-1 min-h-0' : ''} overflow-auto border-t border-white/[0.07] bg-[#0B0712]/80 px-3 py-2 font-mono-num text-[11px] leading-[1.5] select-text`}
        >
          {shown.length === 0 ? (
            <div className="text-zinc-500">
              {logs.length === 0 ? 'No output yet. Press Play (or install an SDK) and the game’s output shows here.' : 'No lines match.'}
            </div>
          ) : (
            shown.map((l, i) => (
              <div key={i} className="flex gap-2 whitespace-pre-wrap break-all">
                <span className="text-zinc-500 shrink-0">{l.ts}</span>
                <span className={`shrink-0 w-10 ${LEVEL_TONE[l.lvl] ?? 'text-zinc-300'}`}>{l.lvl}</span>
                <span className={l.lvl === 'INFO' ? 'text-zinc-200' : LEVEL_TONE[l.lvl]}>{l.msg}</span>
              </div>
            ))
          )}
        </div>
      )}
    </div>
  );
};
