import React from 'react';
import type { F10MenuConfig } from '../types';
import type { HelpTipData } from './PlayView';

export const ControlsView: React.FC<{
  menu: F10MenuConfig;
  onChange: (patch: Partial<F10MenuConfig>) => void;
  onShowTip: (el: HTMLElement, data: HelpTipData) => void;
  onHideTip: () => void;
}> = ({ menu, onChange, onShowTip, onHideTip }) => {
  const selRow = (
    key: keyof F10MenuConfig,
    label: string,
    about: string,
    opts: [string, string][],
  ) => (
    <div className="flex items-center justify-between gap-3 py-2.5 border-b border-white/[0.06] last:border-0">
      <div className="flex items-center gap-2">
        <span className="text-zinc-200 font-medium">{label}</span>
        <span
          className="help-q"
          onMouseEnter={(e) => onShowTip(e.currentTarget, { about, key: String(key), when: 'start' })}
          onMouseLeave={onHideTip}
        >
          ?
        </span>
      </div>
      <select
        value={String(menu[key])}
        onChange={(e) => onChange({ [key]: e.target.value } as Partial<F10MenuConfig>)}
        className="dl-select min-w-[150px]"
      >
        {opts.map(([v, t]) => (
          <option key={v} value={v}>
            {t}
          </option>
        ))}
      </select>
    </div>
  );

  const togRow = (key: keyof F10MenuConfig, label: string, about: string) => {
    const val = Boolean(menu[key]);
    return (
      <div className="flex items-center justify-between gap-3 py-2.5 border-b border-white/[0.06] last:border-0">
        <div className="flex items-center gap-2">
          <span className="text-zinc-200 font-medium">{label}</span>
          <span
            className="help-q"
            onMouseEnter={(e) => onShowTip(e.currentTarget, { about, key: String(key), when: 'start' })}
            onMouseLeave={onHideTip}
          >
            ?
          </span>
        </div>
        <button
          type="button"
          onClick={() => onChange({ [key]: !val } as Partial<F10MenuConfig>)}
          className={`dl-switch ${val ? 'on' : ''}`}
        />
      </div>
    );
  };

  return (
    <div className="h-full flex flex-col px-3 sm:px-6 pb-3 pt-1 gap-4 overflow-hidden">
      <div className="shrink-0">
        <h1 className="text-lg font-semibold tracking-tight text-white">Controls &amp; Input</h1>
        <p className="text-xs text-zinc-400">
          Synced directly with <span className="font-mono-num text-zinc-300">controls.ini</span> &amp;{' '}
          <span className="font-mono-num text-zinc-300">menu_style.ini</span>.
        </p>
      </div>

      <div className="flex-1 overflow-y-auto pr-1 grid grid-cols-1 lg:grid-cols-2 gap-4 content-start">
        <div className="acrylic-card rounded-2xl p-5">
          <div className="text-xs font-semibold uppercase tracking-wider text-zinc-400 mb-3">
            Mouse &amp; Keyboard
          </div>
          {selRow(
            'sensitivity',
            'Mouse Sensitivity',
            'Global mouse look sensitivity multiplier.',
            ['0.25', '0.5', '0.75', '1', '1.25', '1.5', '2', '3'].map((v) => [v, `${v}×`]),
          )}
          {selRow('keyboardLayout', 'Keyboard Layout', 'Physical scancode or regional keyboard layout.', [
            ['auto', 'Auto'],
            ['qwerty', 'QWERTY'],
            ['azerty', 'AZERTY'],
            ['qwertz', 'QWERTZ'],
          ])}
          {selRow('mouseCamera', 'Mouse Camera Mode', 'Direct 1:1 camera input or right-stick emulation.', [
            ['direct', 'Direct (1:1)'],
            ['stick', 'Right-Stick'],
          ])}
          {selRow(
            'vehicleAutoCenter',
            'Vehicle Auto-Center',
            'Camera recentering behavior while driving.',
            [
              ['auto', 'Auto (1.5s hold)'],
              ['on', 'On'],
              ['off', 'Off'],
            ],
          )}
          {togRow('scrollScopeZoom', 'Scroll-Wheel Scope Zoom', 'Zoom weapon scopes using mouse wheel.')}
          {togRow('invertY', 'Invert Mouse Y', 'Inverts vertical mouse look axis.')}
          {togRow('wheelInvert', 'Invert Mouse Wheel', 'Reverses scroll wheel direction.')}
        </div>

        <div className="acrylic-card rounded-2xl p-5">
          <div className="text-xs font-semibold uppercase tracking-wider text-zinc-400 mb-3">
            DualSense &amp; Overlay
          </div>
          {selRow('prompts', 'Button Prompts', 'On-screen input glyph family.', [
            ['auto', 'Auto'],
            ['keys', 'Keyboard & Mouse'],
            ['xbox', 'Xbox'],
            ['playstation', 'PlayStation'],
          ])}
          {selRow('dsTriggers', 'Adaptive Triggers', 'DualSense adaptive trigger resistance.', [
            ['auto', 'Auto'],
            ['on', 'On'],
            ['off', 'Off'],
          ])}
          {selRow('dsTriggerStrength', 'Trigger Strength', 'Adaptive trigger resistance intensity.', [
            ['strong', 'Strong'],
            ['medium', 'Medium'],
            ['weak', 'Weak'],
            ['off', 'Off'],
          ])}
          {selRow('dsLightbar', 'Lightbar Mode', 'DualSense LED lightbar color.', [
            ['dynamic', 'Dynamic'],
            ['off', 'Off'],
            ['blue', 'Blue'],
            ['red', 'Red'],
            ['amber', 'Amber'],
            ['magenta', 'Magenta'],
            ['white', 'White'],
          ])}
          {selRow(
            'hapticsGain',
            'Haptics Gain',
            'Audio-driven haptic feedback gain offset.',
            ['0', '4', '6', '8', '10', '12', '14'].map((v) => [v, `+${v} dB`]),
          )}
          {togRow('perfOverlay', 'Performance Overlay (F3)', 'Show compact frame-time overlay on launch.')}
          {togRow('advisor', 'Startup Advisor', 'Display hardware tips on launch.')}
          {togRow('stretch', 'Stretch to Fill', 'Stretch presentation to window bounds.')}
        </div>
      </div>
    </div>
  );
};
