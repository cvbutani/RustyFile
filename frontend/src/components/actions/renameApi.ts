import { api } from '../../api/client'
import { encodeFsPath } from '../../lib/paths'
import type { FileEntry } from '../../lib/types'

export function renamePath(from: string, to: string, overwrite: boolean) {
  return api.patch(`/api/fs/${encodeFsPath(from)}`, { destination: to, overwrite })
}

/**
 * Whether the item at `destination` may be replaced by `source`. Only a file
 * can replace a file; anything unclear counts as no.
 */
export async function canReplace(source: FileEntry, destination: string): Promise<boolean> {
  if (source.is_dir) return false
  try {
    const target = await api.get<{ is_dir?: boolean }>(`/api/fs/${encodeFsPath(destination)}`)
    // Folder listings carry no `is_dir`, so require an explicit false.
    return target.is_dir === false
  } catch {
    return false
  }
}
