import test from 'node:test'
import assert from 'node:assert/strict'
import { MAX_AUTH_RETRIES, errorAction, isAudioPath, pickEngine } from '../src/lib/playback.ts'

const browser = { isAudio: false, hasMse: true, canNativeHls: false, isApple: false }

test('video uses hls.js where the browser has Media Source Extensions', () => {
  assert.equal(pickEngine(browser), 'hls')
})

test('Safari plays HLS natively', () => {
  assert.equal(pickEngine({ ...browser, canNativeHls: true, isApple: true }), 'native')
})

test('other browsers that claim native HLS still use hls.js', () => {
  assert.equal(pickEngine({ ...browser, canNativeHls: true }), 'hls')
})

test('native HLS is used when there is no MSE', () => {
  assert.equal(pickEngine({ ...browser, hasMse: false, canNativeHls: true }), 'native')
})

test('an unsupported browser gets the direct file', () => {
  assert.equal(pickEngine({ ...browser, hasMse: false }), 'direct')
})

test('audio stays direct', () => {
  assert.equal(pickEngine({ ...browser, isAudio: true, canNativeHls: true, isApple: true }), 'direct')
})

test('audio is recognised by extension', () => {
  assert.equal(isAudioPath('music/Song.MP3'), true)
  assert.equal(isAudioPath('a.flac'), true)
  assert.equal(isAudioPath('film.mp4'), false)
  assert.equal(isAudioPath('mp3'), false)
  assert.equal(isAudioPath('album.mp3/clip.mkv'), false)
})

const fatal = { fatal: true, type: 'networkError', status: undefined, authRetries: 0, mediaRecoveries: 0 }

test('hls.js recovers from non-fatal errors by itself', () => {
  assert.equal(errorAction({ ...fatal, fatal: false, status: 500 }), 'ignore')
})

test('a fatal error falls back to the direct file', () => {
  // ffmpeg unavailable (500 on the playlist), then a codec or decode error.
  assert.equal(errorAction({ ...fatal, status: 500 }), 'fallback')
  assert.equal(errorAction(fatal), 'fallback')
})

test('a request that crossed a session refresh is retried, a bounded number of times', () => {
  assert.equal(errorAction({ ...fatal, status: 401 }), 'retry-auth')
  assert.equal(errorAction({ ...fatal, status: 401, authRetries: MAX_AUTH_RETRIES }), 'fallback')
})

test('a fatal media error is recovered once before falling back', () => {
  // The direct file (MKV, say) may not play at all.
  assert.equal(errorAction({ ...fatal, type: 'mediaError' }), 'recover-media')
  assert.equal(errorAction({ ...fatal, type: 'mediaError', mediaRecoveries: 1 }), 'fallback')
})
