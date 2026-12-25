/** Deleting a selection. */
import { api } from '../api/client'
import { encodeFsPath } from './paths'

/** Moves every path to the trash and returns how many could not be moved. */
export async function bulkDeletePaths(paths: string[]): Promise<number> {
  const results = await Promise.allSettled(
    paths.map((path) => api.delete(`/api/fs/${encodeFsPath(path)}`)),
  )
  return results.filter((r) => r.status === 'rejected').length
}
