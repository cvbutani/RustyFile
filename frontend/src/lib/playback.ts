// How the player gets a file's bytes, and when it gives up on HLS. Free of value
// imports so `node --test` can load it.

export type Engine = 'hls' | 'native' | 'direct'

/** A segment request can cross a session refresh and carry the replaced cookie. */
export const MAX_AUTH_RETRIES = 2

const AUDIO = /\.(aac|aif|aiff|flac|m4a|m4b|mka|mp3|oga|ogg|opus|wav|weba|wma)$/i

export function isAudioPath(path: string): boolean {
  return AUDIO.test(path)
}

export function pickEngine(env: {
  isAudio: boolean
  hasMse: boolean
  canNativeHls: boolean
  isApple: boolean
}): Engine {
  if (env.isAudio) return 'direct'
  // Some non-Apple browsers also claim native HLS; hls.js is used there.
  if (env.canNativeHls && (env.isApple || !env.hasMse)) return 'native'
  return env.hasMse ? 'hls' : 'direct'
}

export function errorAction(error: {
  fatal: boolean
  /** hls.js `ErrorTypes` value. */
  type: string
  status: number | undefined
  authRetries: number
  mediaRecoveries: number
}): 'ignore' | 'retry-auth' | 'recover-media' | 'fallback' {
  if (!error.fatal) return 'ignore'
  if (error.status === 401 && error.authRetries < MAX_AUTH_RETRIES) return 'retry-auth'
  if (error.type === 'mediaError' && error.mediaRecoveries === 0) return 'recover-media'
  return 'fallback'
}
