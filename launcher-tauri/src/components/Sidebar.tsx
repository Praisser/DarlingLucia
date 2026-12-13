import React, { useEffect, useState } from 'react';
import { Play, SlidersHorizontal, Gamepad2, Settings, Pin, SquareTerminal } from 'lucide-react';
import type { HostHardware } from '../types';

export type NavTab = 'PLAY' | 'GRAPHICS' | 'CONTROLS' | 'CONSOLE' | 'SETTINGS';

const NAV_ITEMS: { id: NavTab; label: string; icon: React.FC<{ className?: string }> }[] = [
  { id: 'PLAY', label: 'Play', icon: Play },
  { id: 'GRAPHICS', label: 'Graphics', icon: SlidersHorizontal },
  { id: 'CONTROLS', label: 'Controls', icon: Gamepad2 },
  { id: 'CONSOLE', label: 'Console & Logs', icon: SquareTerminal },
  { id: 'SETTINGS', label: 'Settings', icon: Settings },
];

export const Sidebar: React.FC<{
  active: NavTab;
  onSelect: (t: NavTab) => void;
  version: string;
  modifiedCount: number;
  hardware: HostHardware | null;
}> = ({ active, onSelect, version, modifiedCount, hardware }) => {
  const [pinned, setPinned] = useState(false);
  const [hovered, setHovered] = useState(false);
  const [wide, setWide] = useState(() => window.innerWidth >= 1100);
  useEffect(() => {
    const onResize = () => setWide(window.innerWidth >= 1100);
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, []);
  // A pinned sidebar folds to icons on narrow windows so the page keeps its room.
  const expanded = hovered || (pinned && wide);

  const nvOk = hardware && !hardware.nvHeapUnset;
  const heapText = hardware?.vendor === 'NVIDIA'
    ? (nvOk ? `Heap ${hardware.nvHeapMb ?? 1024} MiB` : `Heap ${hardware.nvHeapMb ?? 512} MiB`)
    : (hardware?.vendor || 'DX12');

  return (
    <aside
      onMouseEnter={() => setHovered(true)}
      onMouseLeave={() => setHovered(false)}
      className="acrylic relative z-30 h-screen border-y-0 border-l-0 flex flex-col justify-between py-3.5 px-2.5 overflow-hidden transition-[width,min-width] duration-200 ease-out"
      style={{ width: expanded ? 216 : 64, minWidth: expanded ? 216 : 64 }}
    >
      <div>
        <div className="flex items-center gap-3 px-1.5 pb-3.5 mb-2.5 border-b border-white/[0.08]">
          <div className="w-9 h-9 min-w-[36px] rounded-xl bg-gradient-to-br from-[#FF5E62] to-[#FFB35C] text-[#140B18] font-bold text-sm flex items-center justify-center tracking-tight">
            DL
          </div>
          {expanded && (
            <div className="overflow-hidden whitespace-nowrap">
              <div className="text-sm font-semibold tracking-tight text-white leading-tight">DarlingLucia</div>
              <div className="text-[11px] text-zinc-400 font-mono-num">{version}</div>
            </div>
          )}
        </div>

        <nav className="flex flex-col gap-1.5">
          {NAV_ITEMS.map(({ id, label, icon: Icon }) => {
            const isActive = active === id;
            return (
              <button
                key={id}
                onClick={() => onSelect(id)}
                className={`relative h-10 w-full rounded-xl border px-2.5 flex items-center gap-3 transition-colors ${
                  isActive
                    ? 'bg-[#FF5E62]/15 border-[#FFB35C]/30 text-white'
                    : 'border-transparent text-zinc-300 hover:text-white hover:bg-white/[0.06]'
                }`}
              >
                {isActive && (
                  <span className="absolute left-0 top-2 bottom-2 w-[3px] rounded-r bg-gradient-to-b from-[#FF5E62] to-[#FFB35C]" />
                )}
                <Icon className={`w-[18px] h-[18px] min-w-[18px] ${isActive ? 'text-[#FFB35C]' : ''}`} />
                {expanded && <span className="text-[13px] font-medium whitespace-nowrap flex-1 text-left">{label}</span>}
                {expanded && id === 'GRAPHICS' && (
                  <span className="text-[10px] font-mono-num px-1.5 py-0.5 rounded-md bg-white/[0.08] text-zinc-300">
                    {modifiedCount}
                  </span>
                )}
              </button>
            );
          })}
        </nav>
      </div>

      <div className="pt-3 border-t border-white/[0.08] flex flex-col gap-2">
        <div className="px-2 py-1.5 rounded-lg bg-white/[0.04] flex items-center gap-2.5 overflow-hidden">
          <span
            className={`w-2 h-2 min-w-[8px] rounded-full ${
              hardware?.vendor === 'NVIDIA' && hardware.nvHeapUnset ? 'bg-[#F59E0B]' : 'bg-[#2DD4BF]'
            }`}
          />
          {expanded && (
            <div className="overflow-hidden whitespace-nowrap">
              <div className="text-[11px] font-medium text-zinc-200 truncate">
                {hardware ? hardware.gpu.replace('NVIDIA GeForce ', '') : 'Scanning GPU...'}
              </div>
              <div
                className={`text-[10px] font-mono-num ${
                  hardware?.vendor === 'NVIDIA' && hardware.nvHeapUnset ? 'text-amber-300/90' : 'text-[#2DD4BF]'
                }`}
              >
                {heapText}
              </div>
            </div>
          )}
        </div>

        <button
          onClick={() => setPinned((p) => !p)}
          className="h-8 w-full rounded-lg px-2.5 flex items-center gap-3 text-zinc-400 hover:text-white hover:bg-white/[0.06] transition"
        >
          <Pin className={`w-4 h-4 min-w-[16px] ${pinned ? 'text-[#FFB35C]' : ''}`} />
          {expanded && <span className="text-xs whitespace-nowrap">{pinned ? 'Unpin Sidebar' : 'Pin Sidebar'}</span>}
        </button>
      </div>
    </aside>
  );
};
