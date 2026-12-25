// Upload logic kept free of React so `node --test` can load it.
import type { DetailedError } from 'tus-js-client'
import { sessionSettled } from './session.ts'

/** What the server does when the name is taken. It replaces when none is sent. */
export type Conflict = 'replace' | 'rename' | 'fail'

/**
 * The server refused the name (`conflict: fail`), at creation or at completion.
 * PATCH also answers 409 for an offset mismatch, so there the message decides.
 */
export function isNameConflict(error: DetailedError): boolean {
  if (error.originalResponse?.getStatus() !== 409) return false
  return (
    error.originalRequest?.getMethod() === 'POST' ||
    (error.originalResponse.getBody?.() ?? '').includes('already exists')
  )
}

/** tus options for a file going into `folder` ('' is the root). The server joins folder + filename. */
export function uploadOptions(folder: string, filename: string, conflict?: Conflict) {
  return {
    endpoint: '/api/tus',
    retryDelays: [0, 1000, 3000, 5000, 10000],
    chunkSize: 5 * 1024 * 1024,
    metadata: { filename, destination: folder, ...(conflict && { conflict }) },
    // The cookie is read when a request leaves, so hold it during a session refresh.
    onBeforeRequest: sessionSettled,
    onShouldRetry: shouldRetry,
  }
}

/**
 * The tus default, plus 401: a request that crossed a session refresh succeeds
 * with the new cookie. `retryDelays` bounds the attempts when the session is gone.
 */
function shouldRetry(error: DetailedError): boolean {
  const status = error.originalResponse?.getStatus() ?? 0
  const clientError = status >= 400 && status < 500
  const retryable = !clientError || status === 401 || status === 409 || status === 423
  return retryable && !isNameConflict(error) && globalThis.navigator?.onLine !== false
}

/**
 * Start an upload. A paused one must be restarted on the same instance: it holds
 * the upload URL, so tus asks the server for its offset and continues from there.
 */
export function startOrResume<T extends { start(): void }>(existing: T | null, create: () => T): T {
  const upload = existing ?? create()
  upload.start()
  return upload
}

/** True while leaving the page would lose an upload. */
export function hasUnfinishedUploads(items: { status: string }[], preparing: boolean): boolean {
  return preparing || items.some((i) => !['complete', 'error', 'skipped'].includes(i.status))
}

export function progressPercent(uploaded: number, total: number): number {
  return total > 0 ? Math.round((uploaded / total) * 100) : 100
}
