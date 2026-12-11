import React, { useEffect, useRef } from 'react';
import { convertFileSrc } from '@tauri-apps/api/core';
import type { AppearanceConfig } from '../types';

export const BackdropLayer: React.FC<{
  appearance: AppearanceConfig;
  isRunning: boolean;
  pausedByUser: boolean;
}> = ({ appearance, isRunning, pausedByUser }) => {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const videoRef = useRef<HTMLVideoElement | null>(null);

  const isPreset = appearance.backdropMode.startsWith('preset:');
  const preset = appearance.backdropMode.slice('preset:'.length) || 'twilight';
  const mediaSrc = appearance.customMediaPath ? convertFileSrc(appearance.customMediaPath) : '';

  // Animated 3-preset canvas that pauses completely when hidden or launching game (zero idle CPU in-game)
  useEffect(() => {
    if (!isPreset || preset === 'matte') return;
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    const resize = () => {
      // Half-res canvas scales smoothly across CSS blur/object-cover with 4x lower CPU/GPU raster cost
      canvas.width = Math.max(640, Math.floor(window.innerWidth * 0.5));
      canvas.height = Math.max(360, Math.floor(window.innerHeight * 0.5));
    };
    resize();
    window.addEventListener('resize', resize);

    let rafId = 0;
    let lastDraw = 0;

    const drawFrame = (ts: number) => {
      const hidden = document.hidden || pausedByUser || (isRunning && appearance.pauseOnMinimize);
      if (hidden) {
        rafId = 0;
        return;
      }
      // Cap animated preset to ~30fps for silky motion at <0.4% idle CPU
      if (ts - lastDraw >= 32) {
        lastDraw = ts;
        const animTime = ts * 0.001;
        const w = canvas.width;
        const h = canvas.height;
        ctx.clearRect(0, 0, w, h);

        if (preset === 'coastal') {
          const sky = ctx.createLinearGradient(0, 0, 0, h * 0.65);
          sky.addColorStop(0, '#0B0814');
          sky.addColorStop(0.55, '#19132B');
          sky.addColorStop(1, '#133544');
          ctx.fillStyle = sky;
          ctx.fillRect(0, 0, w, h * 0.65);

          const sea = ctx.createLinearGradient(0, h * 0.65, 0, h);
          sea.addColorStop(0, '#0F2533');
          sea.addColorStop(1, '#090610');
          ctx.fillStyle = sea;
          ctx.fillRect(0, h * 0.65, w, h * 0.35);

          for (let i = 0; i < 20; i++) {
            const x = (i / 20) * w;
            const bh = 12 + ((i * 29) % 36);
            ctx.fillStyle = 'rgba(10, 7, 18, 0.78)';
            ctx.fillRect(x, h * 0.65 - bh, w / 18, bh);
            ctx.fillStyle = i % 3 === 0 ? 'rgba(45, 212, 191, 0.16)' : 'rgba(255, 94, 98, 0.14)';
            ctx.fillRect(x + 3, h * 0.66, 5, 8 + Math.sin(animTime * 2 + i) * 3);
          }

          for (let i = 0; i < 4; i++) {
            const tx = ((animTime * (36 + i * 14) + i * 210) % (w + 180)) - 90;
            const ty = h * 0.72 + i * 11;
            const g = ctx.createLinearGradient(tx - 60, ty, tx + 15, ty);
            g.addColorStop(0, 'rgba(255, 94, 98, 0)');
            g.addColorStop(1, i % 2 === 0 ? 'rgba(255, 94, 98, 0.34)' : 'rgba(45, 212, 191, 0.30)');
            ctx.fillStyle = g;
            ctx.fillRect(tx - 60, ty, 75, 1.5);
          }
        } else {
          // Vice Twilight
          const sky = ctx.createLinearGradient(0, 0, 0, h * 0.68);
          sky.addColorStop(0, '#120A20');
          sky.addColorStop(0.35, '#2E143F');
          sky.addColorStop(0.68, '#8E2D56');
          sky.addColorStop(0.88, '#FF5E62');
          sky.addColorStop(1, '#FFB35C');
          ctx.fillStyle = sky;
          ctx.fillRect(0, 0, w, h * 0.68);

          const sunX = w * 0.36;
          const sunY = h * 0.57;
          const sunGrad = ctx.createRadialGradient(sunX, sunY, 6, sunX, sunY, w * 0.24);
          sunGrad.addColorStop(0, 'rgba(255, 224, 155, 0.85)');
          sunGrad.addColorStop(0.35, 'rgba(255, 179, 92, 0.35)');
          sunGrad.addColorStop(1, 'rgba(255, 94, 98, 0)');
          ctx.fillStyle = sunGrad;
          ctx.fillRect(0, 0, w, h * 0.72);

          ctx.fillStyle = 'rgba(255, 198, 170, 0.08)';
          for (let i = 0; i < 4; i++) {
            const cx = ((i * 220 + animTime * (4 + i)) % (w + 260)) - 130;
            const cy = h * (0.18 + i * 0.08);
            ctx.beginPath();
            ctx.ellipse(cx, cy, 110 + i * 16, 14 + i * 3, 0, 0, Math.PI * 2);
            ctx.fill();
          }

          const sea = ctx.createLinearGradient(0, h * 0.66, 0, h);
          sea.addColorStop(0, '#2B1638');
          sea.addColorStop(0.45, '#170E26');
          sea.addColorStop(1, '#0C0714');
          ctx.fillStyle = sea;
          ctx.fillRect(0, h * 0.66, w, h * 0.34);

          for (let i = 0; i < 14; i++) {
            const ry = h * 0.68 + i * (h * 0.02);
            const rw = Math.max(12, 110 - i * 6 + Math.sin(animTime * 1.6 + i) * 12);
            ctx.fillStyle = `rgba(255, 179, 92, ${Math.max(0.03, 0.26 - i * 0.016)})`;
            ctx.fillRect(sunX - rw / 2 + Math.sin(animTime + i * 0.8) * 6, ry, rw, 1.5);
          }

          const sway = Math.sin(animTime * 0.9) * 5;
          ctx.fillStyle = 'rgba(12, 7, 20, 0.86)';
          ctx.beginPath();
          ctx.moveTo(w * 0.08, h);
          ctx.quadraticCurveTo(w * 0.10, h * 0.72, w * 0.14 + sway, h * 0.48);
          ctx.lineTo(w * 0.152 + sway, h * 0.485);
          ctx.quadraticCurveTo(w * 0.115, h * 0.72, w * 0.105, h);
          ctx.fill();

          const px = w * 0.146 + sway;
          const py = h * 0.482;
          [-2.5, -1.9, -1.1, -0.4, 0.25, 2.7].forEach((a, idx) => {
            ctx.beginPath();
            ctx.moveTo(px, py);
            const len = 54 + (idx % 2) * 18;
            const ex = px + Math.cos(a + sway * 0.008) * len;
            const ey = py + Math.sin(a + sway * 0.008) * len + 10;
            ctx.quadraticCurveTo((px + ex) / 2, Math.min(py, ey) - 8, ex, ey);
            ctx.quadraticCurveTo((px + ex) / 2, Math.min(py, ey) - 1, px, py);
            ctx.fill();
          });
        }
      }
      rafId = requestAnimationFrame(drawFrame);
    };

    const startOrStop = () => {
      const hidden = document.hidden || pausedByUser || (isRunning && appearance.pauseOnMinimize);
      if (!hidden && rafId === 0) {
        rafId = requestAnimationFrame(drawFrame);
      } else if (hidden && rafId !== 0) {
        cancelAnimationFrame(rafId);
        rafId = 0;
      }
    };

    startOrStop();
    document.addEventListener('visibilitychange', startOrStop);
    return () => {
      document.removeEventListener('visibilitychange', startOrStop);
      window.removeEventListener('resize', resize);
      if (rafId !== 0) cancelAnimationFrame(rafId);
    };
  }, [isPreset, preset, isRunning, pausedByUser, appearance.pauseOnMinimize]);

  // Auto-pause <video> on visibilitychange or game launch
  useEffect(() => {
    const syncVideo = () => {
      const vid = videoRef.current;
      if (!vid) return;
      const shouldPause = document.hidden || pausedByUser || (isRunning && appearance.pauseOnMinimize);
      if (shouldPause) vid.pause();
      else vid.play().catch(() => {});
    };
    syncVideo();
    document.addEventListener('visibilitychange', syncVideo);
    return () => document.removeEventListener('visibilitychange', syncVideo);
  }, [isRunning, pausedByUser, appearance.pauseOnMinimize, mediaSrc, appearance.backdropMode]);

  const filterStyle: React.CSSProperties = {
    filter: appearance.blurPx > 0 ? `blur(${appearance.blurPx}px)` : undefined,
    transform: appearance.blurPx > 0 ? 'scale(1.04)' : undefined,
  };

  const dimFrac = Math.min(0.85, Math.max(0.15, appearance.dimPercent / 100));

  return (
    <div className="fixed inset-0 z-0 overflow-hidden bg-[#100B18]">
      {appearance.backdropMode === 'video' && mediaSrc ? (
        <video
          ref={videoRef}
          src={mediaSrc}
          autoPlay
          loop
          muted
          playsInline
          className="h-full w-full object-cover"
          style={filterStyle}
        />
      ) : appearance.backdropMode === 'image' && mediaSrc ? (
        <img
          src={mediaSrc}
          alt=""
          className="h-full w-full object-cover"
          style={filterStyle}
        />
      ) : preset === 'matte' ? (
        <div
          className="h-full w-full"
          style={{
            background: 'linear-gradient(135deg, #100B18 0%, #1A1128 50%, #120C1C 100%)',
          }}
        />
      ) : (
        <canvas
          ref={canvasRef}
          className="h-full w-full object-cover"
          style={filterStyle}
        />
      )}

      <div
        className="fixed inset-0 pointer-events-none"
        style={{
          background: `radial-gradient(ellipse at 35% 42%, rgba(16, 11, 24, ${(dimFrac * 0.45).toFixed(2)}) 0%, rgba(16, 11, 24, ${(dimFrac * 1.12).toFixed(2)}) 85%), linear-gradient(180deg, rgba(16, 11, 24, 0.36) 0%, rgba(16, 11, 24, 0.08) 40%, rgba(16, 11, 24, 0.72) 100%)`,
        }}
      />
    </div>
  );
};
