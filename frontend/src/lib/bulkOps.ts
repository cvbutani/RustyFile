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

/**
 * One result per path, in order. A request that fails as a whole fails each of
 * its paths and does not stop the later ones.
 */
export async function runBulk(
  paths: string[],
  send: (chunk: string[]) => Promise<{ results: BulkResult[] }>,
): Promise<BulkResult[]> {
  const results: BulkResult[] = []
  for (const chunk of chunkPaths(paths)) {
    try {
      results.push(...(await send(chunk)).results)
    } catch (err) {
      const status = (err as { status?: number }).status ?? 0
      const error = err instanceof Error ? err.message : 'Failed'
      results.push(...chunk.map((path) => ({ path, status, error })))
    }
  }
  return results
}

export const succeeded = (result: BulkResult) => result.status >= 200 && result.status < 300
