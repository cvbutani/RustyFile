import { useCallback, useEffect, useRef, useState } from 'react'
import type Hls from 'hls.js/light'
import { encodeFsPath } from '../lib/paths'
import { errorAction, isAudioPath, pickEngine } from '../lib/playback'
import { lastRefreshed, sessionSettled, waitForRefresh } from '../lib/session'

/**
 * Feed the video element: HLS where possible, otherwise the file itself. Auth is
 * the session cookie, which the browser adds to every playlist, segment and
 * Range request.
 */
export function usePlayback(videoRef: React.RefObject<HTMLVideoElement | null>, filePath: string) {
  const [failedPath, setFailedPath] = useState<string | null>(null)
  const resume = useRef<{ path: string; time: number; play: boolean } | null>(null)
  const failed = failedPath === filePath

  useEffect(() => {
    const video = videoRef.current
    if (!video) return

    const directUrl = `/api/fs/download/${encodeFsPath(filePath)}?inline=true`
    const playlistUrl = `/api/hls/playlist/${encodeFsPath(filePath)}`
    const engine = failed
      ? 'direct'
      : pickEngine({
          isAudio: isAudioPath(filePath),
          hasMse: 'MediaSource' in window || 'ManagedMediaSource' in window,
          canNativeHls: video.canPlayType('application/vnd.apple.mpegurl') !== '',
          isApple: navigator.vendor.startsWith('Apple'),
        })

    let disposed = false
    let hls: Hls | null = null

    const keepPosition = () => {
      // Before metadata arrives there is no position worth keeping.
      if (video.readyState > 0) {
        resume.current = { path: filePath, time: video.currentTime, play: !video.paused }
      }
    }

    const fallBack = () => {
      if (disposed) return
      keepPosition()
      setFailedPath(filePath)
    }

    const startHls = async () => {
      const { default: HlsPlayer } = await import('hls.js/light')
      if (disposed) return
      if (!HlsPlayer.isSupported()) return fallBack()

      const { manifestLoadPolicy, fragLoadPolicy } = HlsPlayer.DefaultConfig
      const player = new HlsPlayer({
        // The CSP has no worker-src for blob: URLs.
        enableWorker: false,
        // The server answers only once ffprobe or ffmpeg has finished.
        manifestLoadPolicy: {
          default: { ...manifestLoadPolicy.default, maxTimeToFirstByteMs: 35_000, maxLoadTimeMs: 40_000 },
        },
        fragLoadPolicy: {
          default: { ...fragLoadPolicy.default, maxTimeToFirstByteMs: 125_000, maxLoadTimeMs: 130_000 },
        },
      })
      hls = player

      let authRetries = 0
      let mediaRecoveries = 0
      let refreshedBefore = lastRefreshed()
      let loaded = false
      player.on(HlsPlayer.Events.MANIFEST_PARSED, () => {
        loaded = true
      })
      player.on(HlsPlayer.Events.FRAG_LOADED, () => {
        authRetries = 0
        refreshedBefore = lastRefreshed()
      })
      player.on(HlsPlayer.Events.ERROR, (_event, data) => {
        const action = errorAction({
          fatal: data.fatal,
          type: data.type,
          status: data.response?.code,
          authRetries,
          mediaRecoveries,
        })
        if (action === 'fallback') fallBack()
        if (action === 'recover-media') {
          mediaRecoveries += 1
          // Re-attaching pauses the element; `loadedmetadata` resumes it.
          keepPosition()
          player.recoverMediaError()
        }
        if (action !== 'retry-auth') return
        authRetries += 1
        void (async () => {
          await sessionSettled()
          await waitForRefresh(refreshedBefore)
          if (disposed) return
          if (loaded) player.startLoad()
          else player.loadSource(playlistUrl)
        })()
      })

      player.loadSource(playlistUrl)
      player.attachMedia(video)
    }

    if (engine === 'hls') {
      startHls().catch(fallBack)
    } else {
      if (engine === 'native') video.addEventListener('error', fallBack)
      video.src = engine === 'native' ? playlistUrl : directUrl
    }

    return () => {
      disposed = true
      video.removeEventListener('error', fallBack)
      hls?.destroy()
      video.removeAttribute('src')
      video.load()
    }
  }, [videoRef, filePath, failed])

  /** Call on `loadedmetadata`: puts playback back where the fallback left it. */
  return useCallback(() => {
    const video = videoRef.current
    const saved = resume.current
    resume.current = null
    if (!video || saved?.path !== filePath) return
    video.currentTime = saved.time
    if (saved.play) video.play().catch(() => {})
  }, [videoRef, filePath])
}
