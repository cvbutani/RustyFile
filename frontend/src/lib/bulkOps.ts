/** Sending a bulk operation of any size to the `/api/ops` endpoints. */

export interface BulkResult {
  path: string
  status: number
  target?: string
  error?: string
}

/** The server takes 1000 items and 1 MiB per request. */
const MAX_ITEMS = 1000
const MAX_PATH_BYTES = 900_000

export function chunkPaths(paths: string[]): string[][] {
  const encoder = new TextEncoder()
  const chunks: string[][] = []
  let chunk: string[] = []
  let bytes = 0
  for (const path of paths) {
    const size = encoder.encode(JSON.stringify(path)).length + 1
    if (chunk.length > 0 && (chunk.length === MAX_ITEMS || bytes + size > MAX_PATH_BYTES)) {
      chunks.push(chunk)
      chunk = []
      bytes = 0
    }
    chunk.push(path)
    bytes += size
  }
  if (chunk.length > 0) chunks.push(chunk)
  return chunks
}

/** The error of paths whose request may still be changing files. */
export const MAY_BE_RUNNING = 'may still be running; refresh before retrying'

/**
 * One result per path, in order. A request that fails as a whole fails each of
 * its paths. After a timeout or a network error the server may still be working,
 * so nothing more is sent.
 */
export async function runBulk(
  paths: string[],
  send: (chunk: string[]) => Promise<{ results: BulkResult[] }>,
): Promise<BulkResult[]> {
  const results: BulkResult[] = []
  let stopped = false
  for (const chunk of chunkPaths(paths)) {
    const fail = (status: number, error: string) =>
      results.push(...chunk.map((path) => ({ path, status, error })))
    if (stopped) {
      fail(0, 'not sent')
      continue
    }
    try {
      results.push(...(await send(chunk)).results)
    } catch (err) {
      const status = (err as { status?: number }).status ?? 0
      stopped = status === 0 || status === 408
      fail(status, stopped ? MAY_BE_RUNNING : err instanceof Error ? err.message : 'Failed')
    }
  }
  return results
}

export const succeeded = (result: BulkResult) => result.status >= 200 && result.status < 300
