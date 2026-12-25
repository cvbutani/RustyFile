import { useRef, useState, useCallback } from 'react'
import { useLocation, useNavigate } from 'react-router'
import { NavArrowLeft, NavArrowRight } from 'iconoir-react'
import { encodeFsPath, extractFsPath } from '../lib/paths'
import Breadcrumbs from '../components/Breadcrumbs'
import { iconButton, secondaryButton } from '../lib/ui'
import VideoControls from '../components/VideoControls'
import { usePlayback } from '../hooks/usePlayback'

export default function PlayerPage() {
  const location = useLocation()
  const navigate = useNavigate()
  const videoRef = useRef<HTMLVideoElement>(null)
  const containerRef = useRef<HTMLDivElement>(null)

  const [playing, setPlaying] = useState(false)
  const [duration, setDuration] = useState(0)
  const [currentTime, setCurrentTime] = useState(0)
  const [controlsVisible, setControlsVisible] = useState(false)

  // Extract path from URL: /play/path/to/file.mp4 -> "path/to/file.mp4"
  const filePath = extractFsPath(location.pathname, '/play/')

  // Build parent directory path for RETURN navigation
  const parentSegments = filePath.split('/')
  parentSegments.pop()
  const parentPath = parentSegments.join('/')

  // Detect touch device for persistent controls
  const isTouchDevice = 'ontouchstart' in window

  const restorePosition = usePlayback(videoRef, filePath)

  const togglePlay = useCallback(() => {
    const video = videoRef.current
    if (!video) return
    if (video.paused) {
      video.play()
    } else {
      video.pause()
    }
  }, [])

  const handleSeek = useCallback((time: number) => {
    const video = videoRef.current
    if (!video) return
    video.currentTime = time
  }, [])

  const handleToggleFullscreen = useCallback(() => {
    const el = containerRef.current
    if (!el) return
    if (document.fullscreenElement) {
      document.exitFullscreen()
    } else {
      el.requestFullscreen()
    }
  }, [])

  // Keyboard handler for container
  const handleKeyDown = useCallback((e: React.KeyboardEvent) => {
    const video = videoRef.current
    if (!video) return

    switch (e.key) {
      case ' ':
        e.preventDefault()
        togglePlay()
        break
      case 'ArrowLeft':
        e.preventDefault()
        video.currentTime = Math.max(0, video.currentTime - 5)
        break
      case 'ArrowRight':
        e.preventDefault()
        video.currentTime = Math.min(video.duration, video.currentTime + 5)
        break
      case 'f':
        e.preventDefault()
        handleToggleFullscreen()
        break
    }
  }, [togglePlay, handleToggleFullscreen])

  return (
    <div className="matte flex-1 flex flex-col h-full overflow-hidden">
      {/* Header with navigation */}
      <header className="h-16 border-b border-rule flex items-center px-3 md:px-6 shrink-0 gap-3 z-50">
        <div className="hidden sm:flex items-center shrink-0">
          <button
            onClick={() => navigate(-1)}
            className={iconButton}
            title="Back"
          >
            <NavArrowLeft width={20} height={20} strokeWidth={1.8} />
          </button>
          <button
            onClick={() => navigate(1)}
            className={iconButton}
            title="Forward"
          >
            <NavArrowRight width={20} height={20} strokeWidth={1.8} />
          </button>
        </div>
        <Breadcrumbs
          path={filePath}
          onNavigate={(p) => navigate(`/browse/${encodeFsPath(p)}`)}
        />
        <button
          onClick={() => navigate(`/browse/${encodeFsPath(parentPath)}`)}
          className={`${secondaryButton} ml-auto shrink-0`}
        >
          Close
        </button>
      </header>

      {/* Video container */}
      <div className="flex-1 flex items-center justify-center p-0 md:p-6 overflow-hidden">
        <div
          ref={containerRef}
          tabIndex={0}
          className="relative w-full md:w-[80vw] max-w-[1400px] aspect-video border-0 md:border md:border-rule md:rounded-xl overflow-hidden"
          onMouseEnter={() => setControlsVisible(true)}
          onMouseLeave={() => { if (!isTouchDevice) setControlsVisible(false) }}
          onClick={() => { if (isTouchDevice) setControlsVisible((v) => !v) }}
          onKeyDown={handleKeyDown}
        >
          <video
            ref={videoRef}
            className="w-full h-full object-contain bg-black"
            onClick={(e) => { if (!isTouchDevice) { e.stopPropagation(); togglePlay() } }}
            onTimeUpdate={() =>
              setCurrentTime(videoRef.current?.currentTime ?? 0)
            }
            onLoadedMetadata={restorePosition}
            onDurationChange={() => {
              const length = videoRef.current?.duration ?? 0
              setDuration(Number.isFinite(length) ? length : 0)
            }}
            onEmptied={() => {
              // A new source: the element reports no `pause` or `timeupdate` for it.
              setPlaying(false)
              setCurrentTime(0)
              setDuration(0)
            }}
            onPlay={() => setPlaying(true)}
            onPause={() => setPlaying(false)}
          />

          {/* Custom controls overlay */}
          <div
            className={`absolute inset-0 transition-opacity duration-200 ${
              controlsVisible || isTouchDevice ? 'opacity-100' : 'opacity-0'
            }`}
          >
            <VideoControls
              videoRef={videoRef}
              duration={duration}
              currentTime={currentTime}
              playing={playing}
              onTogglePlay={togglePlay}
              onSeek={handleSeek}
              onToggleFullscreen={handleToggleFullscreen}
            />
          </div>
        </div>
      </div>
    </div>
  )
}
