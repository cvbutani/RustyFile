/** Deleting a selection. */
import { api } from '../api/client'
import { runBulk, succeeded, type BulkResult } from './bulkOps'

/** Moves every path to the trash and returns how many could not be moved. */
export async function bulkDeletePaths(paths: string[]): Promise<number> {
  const results = await runBulk(paths, (chunk) =>
    api.post<{ results: BulkResult[] }>('/api/ops/delete', { paths: chunk }),
  )
  return results.filter((r) => !succeeded(r)).length
}
