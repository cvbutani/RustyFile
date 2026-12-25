import { api } from '../../api/client'
import { runBulk, type BulkResult } from '../../lib/bulkOps'

export type TransferMode = 'move' | 'copy'

export function transferPaths(
  mode: TransferMode,
  paths: string[],
  destination: string,
  conflict: 'fail' | 'replace' | 'rename' = 'fail',
): Promise<BulkResult[]> {
  return runBulk(paths, (chunk) =>
    api.post<{ results: BulkResult[] }>(`/api/ops/${mode}`, { paths: chunk, destination, conflict }),
  )
}
