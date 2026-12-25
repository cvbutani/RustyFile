import { useRef, useState, useCallback } from 'react'
import { Expand, Pause, Play, SoundHigh, SoundOff } from 'iconoir-react'
import { iconButton } from '../lib/ui'

interface VideoControlsProps {
  videoRef: React.RefObject<HTMLVideoElement | null>
  duration: number
  currentTime: number
  playing: boolean
  onTogglePlay: () => void
  onSeek: (time: number) => void
  onToggleFullscreen: () => void
}

function formatTime(seconds: number): string {
  const mins = Math.floor(seconds / 60)
  const secs = Math.floor(seconds % 60)
  return `${String(mins).padStart(2, '0')}:${String(secs).padStart(2, '0')}`
}

export default function VideoControls({
  videoRef,
  duration,
  currentTime,
  playing,
  onTogglePlay,
  onSeek,
  onToggleFullscreen,
}: VideoControlsProps) {
  const scrubberRef = useRef<HTMLDivElement>(null)
  const [volume, setVolume] = useState(1)
  const [muted, setMuted] = useState(false)

  const progress = duration > 0 ? (currentTime / duration) * 100 : 0

  const handleScrubberClick = useCallback(
    (e: React.MouseEvent<HTMLDivElement>) => {
      const bar = scrubberRef.current
      if (!bar || duration <= 0) return
      const rect = bar.getBoundingClientRect()
      const x = e.clientX - rect.left
      const ratio = Math.max(0, Math.min(1, x / rect.width))
      onSeek(ratio * duration)
    },
    [duration, onSeek],
  )

  const handleVolumeToggle = useCallback(() => {
    const video = videoRef.current
    if (!video) return
    if (muted) {
      video.muted = false
      video.volume = volume
      setMuted(false)
    } else {
      video.muted = true
      setMuted(true)
    }
  }, [videoRef, muted, volume])

  // Keep volume in sync when user unmutes
  const handleVolumeUp = useCallback(() => {
    const video = videoRef.current
    if (!video) return
    const next = Math.min(1, volume + 0.25)
    video.volume = next
    video.muted = false
    setVolume(next)
    setMuted(false)
  }, [videoRef, volume])

  return (
    <div className="absolute inset-x-2 bottom-2 rounded-[22px] bg-[rgba(24,22,20,0.66)] border border-white/15 px-4 py-2">
      {/* Scrubber bar */}
      <div
        ref={scrubberRef}
        className="relative w-full h-6 flex items-center cursor-pointer"
        onClick={handleScrubberClick}
      >
        <div className="absolute inset-x-0 h-1.5 rounded-[2px] bg-sunken">
          <div className="absolute inset-y-0 left-0 rounded-[2px] bg-accent" style={{ width: `${progress}%` }} />
        </div>
        <div
          className="absolute top-1/2 -translate-y-1/2 -translate-x-1/2 size-3 rounded-full bg-ink"
          style={{ left: `${progress}%` }}
        />
      </div>

      {/* Controls row */}
      <div className="flex items-center gap-2">
        <button
          onClick={onTogglePlay}
          aria-label={playing ? 'Pause' : 'Play'}
          className="flex items-center justify-center size-11 rounded-full bg-accent text-on-accent active:scale-95 transition"
        >
          {playing ? <Pause width={22} height={22} strokeWidth={1.8} /> : <Play width={22} height={22} strokeWidth={1.8} />}
        </button>
        <button
          onClick={handleVolumeToggle}
          onDoubleClick={handleVolumeUp}
          className={iconButton}
          title={muted ? 'Unmute' : 'Mute'}
          aria-label={muted ? 'Unmute' : 'Mute'}
        >
          {muted ? <SoundOff width={20} height={20} /> : <SoundHigh width={20} height={20} />}
        </button>
        <span className="ml-auto font-mono text-[12px] tabular-nums">
          <span className="text-ink">{formatTime(currentTime)}</span>
          <span className="text-ink-2"> / {formatTime(duration)}</span>
        </span>
        <button onClick={onToggleFullscreen} className={iconButton} title="Full screen" aria-label="Full screen">
          <Expand width={20} height={20} strokeWidth={1.8} />
        </button>
      </div>
    </div>
  )
}
