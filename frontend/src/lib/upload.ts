// Upload logic kept free of React so `node --test` can load it.
import type { DetailedError } from 'tus-js-client'
import { withSessionLock } from './session.ts'

/** tus options for a file going into `folder` ('' is the root). The server joins folder + filename. */
export function uploadOptions(folder: string, filename: string) {
  return {
    endpoint: '/api/tus',
    retryDelays: [0, 1000, 3000, 5000, 10000],
    chunkSize: 5 * 1024 * 1024,
    metadata: { filename, destination: folder },
    // The cookie is read when a request leaves, so hold it during a session refresh.
    onBeforeRequest: () => withSessionLock(async () => {}),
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
  return retryable && globalThis.navigator?.onLine !== false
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

export function progressPercent(uploaded: number, total: number): number {
  return total > 0 ? Math.round((uploaded / total) * 100) : 100
}

interface DropData {
  files: ArrayLike<File>
  items?: ArrayLike<{
    kind: string
    webkitGetAsEntry?: () => { isDirectory: boolean } | null
    getAsFile(): File | null
  }>
}

/**
 * Files from a drop, without folders. A dropped folder shows up as a File, often
 * of size 0, which the server would store as an empty file. Call during the drop
 * event: the browser empties the data afterwards.
 */
export function droppedFiles(data: DropData): File[] {
  if (!data.items?.length) return Array.from(data.files)
  return Array.from(data.items)
    .filter((item) => item.kind === 'file' && !item.webkitGetAsEntry?.()?.isDirectory)
    .map((item) => item.getAsFile())
    .filter((file): file is File => file !== null)
}
