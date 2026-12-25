/** Pure rules for renaming, moving and copying entries. */
import { succeeded, type BulkResult } from './bulkOps.ts'
import type { FileEntry } from './types'

/** Why `name` cannot be used as a file or folder name, or null if it can. */
export function validateName(name: string): string | null {
  if (!name.trim()) return 'Enter a name'
  if (name === '.' || name === '..') return `“${name}” is not allowed as a name`
  if (/[/\\]/.test(name)) return 'A name cannot contain / or \\'
  if ([...name].some((c) => c < ' ' || c === '\x7f')) return 'A name cannot contain control characters'
  if (new TextEncoder().encode(name).length > 255) return 'This name is too long'
  return null
}

export function parentPath(path: string): string {
  return path.slice(0, Math.max(path.lastIndexOf('/'), 0))
}

export function joinPath(folder: string, name: string): string {
  return folder ? `${folder}/${name}` : name
}

const isInsideItself = (entries: FileEntry[], folder: string) =>
  entries.some((e) => e.is_dir && (folder === e.path || folder.startsWith(`${e.path}/`)))

/** Why `entries` cannot be copied into `folder` ('' is the root), or null if they can. */
export function copyBlocker(entries: FileEntry[], folder: string): string | null {
  return isInsideItself(entries, folder) ? 'A folder cannot be copied into itself' : null
}

/** Why `entries` cannot be moved into `folder` ('' is the root), or null if they can. */
export function moveBlocker(entries: FileEntry[], folder: string): string | null {
  if (isInsideItself(entries, folder)) return 'A folder cannot be moved into itself'
  if (entries.every((e) => parentPath(e.path) === folder)) return 'Already in this folder'
  return null
}

export interface TransferResult {
  done: FileEntry[]
  /** Refused because the destination name is taken. */
  conflicts: FileEntry[]
  failed: { entry: FileEntry; reason: string }[]
}

/** Sends `entries` in one bulk operation and sorts out what happened to each. */
export async function transferEntries(
  entries: FileEntry[],
  send: (paths: string[]) => Promise<BulkResult[]>,
): Promise<TransferResult> {
  const result: TransferResult = { done: [], conflicts: [], failed: [] }
  if (entries.length === 0) return result
  const outcomes = await send(entries.map((e) => e.path))
  entries.forEach((entry, i) => {
    const outcome = outcomes[i]
    if (outcome && succeeded(outcome)) result.done.push(entry)
    else if (outcome?.status === 409) result.conflicts.push(entry)
    else result.failed.push({ entry, reason: outcome?.error ?? 'Failed' })
  })
  return result
}
