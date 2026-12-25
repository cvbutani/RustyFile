/** Pure rules for renaming and moving entries. */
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

/** Why `entries` cannot be moved into `folder` ('' is the root), or null if they can. */
export function moveBlocker(entries: FileEntry[], folder: string): string | null {
  if (entries.some((e) => e.is_dir && (folder === e.path || folder.startsWith(`${e.path}/`)))) {
    return 'A folder cannot be moved into itself'
  }
  if (entries.every((e) => parentPath(e.path) === folder)) return 'Already in this folder'
  return null
}

export interface MoveResult {
  moved: FileEntry[]
  /** Refused because the destination name is taken. */
  conflicts: FileEntry[]
  failed: { entry: FileEntry; reason: string }[]
}

/**
 * Move `entries` into `folder` one at a time, carrying on past failures.
 * Entries that are already there are left alone.
 */
export async function moveEntries(
  entries: FileEntry[],
  folder: string,
  rename: (from: string, to: string, overwrite: boolean) => Promise<unknown>,
  overwrite = false,
): Promise<MoveResult> {
  const result: MoveResult = { moved: [], conflicts: [], failed: [] }
  for (const entry of entries) {
    if (parentPath(entry.path) === folder) continue
    try {
      await rename(entry.path, joinPath(folder, entry.name), overwrite)
      result.moved.push(entry)
    } catch (err) {
      if ((err as { status?: number }).status === 409) result.conflicts.push(entry)
      else result.failed.push({ entry, reason: err instanceof Error ? err.message : 'Failed' })
    }
  }
  return result
}
