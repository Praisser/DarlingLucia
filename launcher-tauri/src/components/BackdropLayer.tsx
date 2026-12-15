import { useEffect, useRef } from 'react'
import { motion } from 'framer-motion'
import type { LauncherSettings } from '@/types/launcher'

export const PRESET_BACKDROP_IMAGES: Record<string, string | null> = {
  'vice-twilight': '/backdrops/vice-twilight.jpg',
  'coastal-night': '/backdrops/coastal-night.jpg',
  'studio-matte': null,
}

interface BackdropLayerProps {
  activeTabIsPlay: boolean
  settings: LauncherSettings
  isGameRunning: boolean
  isDragOver: boolean
}

export default function BackdropLayer({
  activeTabIsPlay,
  settings,
  isGameRunning,
  isDragOver,
}: BackdropLayerProps) {
  const videoRef = useRef<HTMLVideoElement | null>(null)

  const shouldAnimate =
    settings.backdropPlaying && !(settings.pauseMediaInGame && isGameRunning)

  useEffect(() => {
    const vid = videoRef.current
    if (!vid) return
    if (shouldAnimate) {
      void vid.play().catch(() => {})
    } else {
      vid.pause()
    }
  }, [shouldAnimate, settings.customBackdropUrl])

  const themeTint =
    settings.theme === 'twilight-plum'
      ? 'radial-gradient(circle at 15% 10%, rgba(244, 63, 94, 0.16), transparent 52%), radial-gradient(circle at 88% 85%, rgba(168, 85, 247, 0.14), transparent 52%)'
      : settings.theme === 'coastal-teal'
        ? 'radial-gradient(circle at 15% 12%, rgba(45, 212, 191, 0.16), transparent 52%), radial-gradient(circle at 88% 82%, rgba(56, 189, 248, 0.12), transparent 52%)'
        : 'radial-gradient(circle at 20% 0%, rgba(244, 63, 94, 0.06), transparent 50%)'

  const presetImage = PRESET_BACKDROP_IMAGES[settings.backdropPreset] ?? null
  const dimAlpha = Math.min(0.94, Math.max(0.2, settings.backdropDim / 100))
  // On the Play screen, keep the artwork crisp and full-bleed; blur only on inner configuration tabs
  const effectiveBlur = activeTabIsPlay ? 0 : settings.backdropBlur

  return (
    <div className="pointer-events-none fixed inset-0 z-0 overflow-hidden bg-[#0a0a0a]">
      {/* Custom Uploaded / Dropped Media Layer */}
      {settings.customBackdropUrl && settings.backdropPreset === 'custom' ? (
        settings.customBackdropType === 'video' ? (
          <video
            ref={videoRef}
            src={settings.customBackdropUrl}
            muted
            loop
            playsInline
            style={{
              filter: effectiveBlur > 0 ? `blur(${effectiveBlur}px)` : undefined,
              opacity: activeTabIsPlay ? 0.92 : 0.16,
            }}
            className="w-full h-full object-cover transition-all duration-500"
          />
        ) : (
          <img
            src={settings.customBackdropUrl}
            alt=""
            style={{
              filter: effectiveBlur > 0 ? `blur(${effectiveBlur}px)` : undefined,
              opacity: activeTabIsPlay ? 0.92 : 0.16,
            }}
            className="w-full h-full object-cover transition-all duration-500"
          />
        )
      ) : presetImage ? (
        /* Bundled Cinematic Key-Art Backdrop with GPU Slow Drift */
        <motion.img
          src={presetImage}
          alt=""
          animate={
            shouldAnimate && activeTabIsPlay
              ? { scale: [1.01, 1.05, 1.01] }
              : { scale: 1.01 }
          }
          transition={
            shouldAnimate
              ? { duration: 26, repeat: Infinity, ease: 'easeInOut' }
              : { duration: 0.3 }
          }
          style={{
            filter: effectiveBlur > 0 ? `blur(${effectiveBlur}px)` : undefined,
            opacity: activeTabIsPlay ? 0.88 : 0.12,
          }}
          className="w-full h-full object-cover object-center transition-opacity duration-500"
        />
      ) : (
        /* Studio Matte Obsidian Gradient */
        <div
          className="absolute inset-0"
          style={{
            backgroundImage:
              'radial-gradient(ellipse at 65% 25%, rgba(255,255,255,0.04), transparent 55%)',
          }}
        />
      )}

      {/* Theme Accent Wash */}
      {!activeTabIsPlay && (
        <div className="absolute inset-0" style={{ backgroundImage: themeTint }} />
      )}

      {/* Adaptive Vignette: Open & Cinematic on Play, Deep Smoked Veil on Inner Tabs */}
      {activeTabIsPlay ? (
        <div
          className="absolute inset-0 transition-opacity duration-300"
          style={{
            background:
              'linear-gradient(90deg, #0a0a0a 0%, rgba(10,10,10,0.82) 34%, rgba(10,10,10,0.16) 72%, rgba(10,10,10,0.45) 100%), linear-gradient(180deg, rgba(10,10,10,0.55) 0%, rgba(10,10,10,0.04) 40%, rgba(10,10,10,0.72) 78%, #0a0a0a 100%)',
          }}
        />
      ) : (
        <div
          className="absolute inset-0 transition-opacity duration-300"
          style={{
            backgroundColor: `rgba(10, 10, 10, ${Math.max(0.88, dimAlpha)})`,
          }}
        />
      )}

      {/* Global Drag & Drop Media Overlay */}
      {isDragOver && (
        <div className="absolute inset-5 z-50 rounded-2xl border border-dashed border-white/40 bg-[#0a0a0a]/92 backdrop-blur-xl flex flex-col items-center justify-center gap-1.5">
          <span className="text-[15px] font-semibold text-white">
            Drop Custom Wallpaper or Video
          </span>
          <span className="text-[12px] text-[#888888]">
            Supports PNG, JPG, WebP, MP4, and WebM
          </span>
        </div>
      )}
    </div>
  )
}
