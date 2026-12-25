/** Restoring a selection from the trash. */

/** One entry's outcome from a bulk trash request. */
export interface TrashResult {
  id: number
  status: number
  path?: string
  error?: string
}

/** Most ids one restore request may name. */
const MAX_IDS = 1000

type Post = (body: { ids: number[]; rename: boolean }) => Promise<{ results: TrashResult[] }>

/**
 * Restores `ids` in as many requests as the server's limit needs. If a request
 * fails, its ids and all later ones come back with status 0.
 */
export async function restoreEntries(post: Post, ids: number[], rename: boolean): Promise<TrashResult[]> {
  const results: TrashResult[] = []
  for (let start = 0; start < ids.length; start += MAX_IDS) {
    try {
      const res = await post({ ids: ids.slice(start, start + MAX_IDS), rename })
      results.push(...res.results)
    } catch (err) {
      const error = err instanceof Error ? err.message : 'Request failed'
      return results.concat(ids.slice(start).map((id) => ({ id, status: 0, error })))
    }
  }
  return results
}

/**
 * Splits results by what to do about them. `gone` entries (404) were already
 * permanently deleted or restored, so they are no longer in the trash.
 */
export function sortResults(results: TrashResult[]) {
  const withStatus = (status: number) => results.filter((r) => r.status === status).map((r) => r.id)
  return {
    done: withStatus(200),
    gone: withStatus(404),
    conflicts: withStatus(409),
    failed: results.filter((r) => ![200, 404, 409].includes(r.status)),
  }
}
