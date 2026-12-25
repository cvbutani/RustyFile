// Upload logic kept free of React and of value imports so `node --test` can load it.

/** tus options for a file going into `folder` ('' is the root). The server joins folder + filename. */
export function uploadOptions(folder: string, filename: string) {
  return {
    endpoint: '/api/tus',
    retryDelays: [0, 1000, 3000, 5000, 10000],
    chunkSize: 5 * 1024 * 1024,
    metadata: { filename, destination: folder },
  }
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
