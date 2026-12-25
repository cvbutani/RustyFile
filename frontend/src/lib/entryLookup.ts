/** Turns bare paths (favorites, recent) into file entries. */
import type { FileEntry } from './types'

/** How many requests run at once. */
export const LOOKUP_CONCURRENCY = 4

/** What `GET /api/fs/{path}` answers: a directory has `items`, a file is itself an entry. */
export type FsAnswer = { items: FileEntry[]; truncated?: boolean } | FileEntry

export interface Lookup {
  found: Map<string, FileEntry>
  /** Paths that could not be checked. Paths in neither are gone. */
  failed: Set<string>
}

/** `Promise.allSettled` over `items`, with at most `limit` tasks in flight. */
export async function mapLimit<T, R>(
  items: T[],
  limit: number,
  task: (item: T) => Promise<R>,
): Promise<PromiseSettledResult<R>[]> {
  const results = new Array<PromiseSettledResult<R>>(items.length)
  let next = 0
  const worker = async () => {
    while (next < items.length) {
      const i = next++
      try {
        results[i] = { status: 'fulfilled', value: await task(items[i]) }
      } catch (reason) {
        results[i] = { status: 'rejected', reason }
      }
    }
  }
  await Promise.all(Array.from({ length: Math.min(limit, items.length) }, worker))
  return results
}

export function isNotFound(err: unknown): boolean {
  return (err as { status?: number } | null)?.status === 404
}

export function parentPath(path: string): string {
  return path.slice(0, Math.max(path.lastIndexOf('/'), 0))
}

/** Whether `path` is one of `roots` or lies below one. */
export function isWithin(path: string, roots: string[]): boolean {
  return roots.some((root) => path === root || path.startsWith(`${root}/`))
}

/** Drop paths that another path in the list already contains. */
export function topmost(paths: string[]): string[] {
  return paths.filter((path) => !isWithin(path, paths.filter((other) => other !== path)))
}

/**
 * Look paths up through their parent folders, one request per folder, since a
 * folder's own request does not describe the folder.
 */
export async function lookupEntries(
  paths: string[],
  fetchPath: (path: string) => Promise<FsAnswer>,
): Promise<Lookup> {
  const found = new Map<string, FileEntry>()
  const failed = new Set<string>()
  /** Paths past the end of a truncated listing. */
  const unlisted: string[] = []

  const byParent = new Map<string, string[]>()
  for (const path of paths) {
    const parent = parentPath(path)
    const siblings = byParent.get(parent)
    if (siblings) siblings.push(path)
    else byParent.set(parent, [path])
  }

  await mapLimit([...byParent], LOOKUP_CONCURRENCY, async ([parent, wanted]) => {
    try {
      const answer = await fetchPath(parent)
      if (!('items' in answer)) return
      const listed = new Map(answer.items.map((entry) => [entry.path, entry]))
      for (const path of wanted) {
        const entry = listed.get(path)
        if (entry) found.set(path, entry)
        else if (answer.truncated) unlisted.push(path)
      }
    } catch (err) {
      if (!isNotFound(err)) wanted.forEach((path) => failed.add(path))
    }
  })

  await mapLimit(unlisted, LOOKUP_CONCURRENCY, async (path) => {
    try {
      const answer = await fetchPath(path)
      found.set(path, 'items' in answer ? folderEntry(path) : answer)
    } catch (err) {
      if (!isNotFound(err)) failed.add(path)
    }
  })

  return { found, failed }
}

/** A folder known to exist but not described by any listing. */
function folderEntry(path: string): FileEntry {
  return {
    name: path.slice(path.lastIndexOf('/') + 1),
    path,
    is_dir: true,
    size: 0,
    modified: new Date(0).toISOString(),
    mime_type: null,
    extension: null,
  }
}
