import { lazy } from 'react'
import { Copy, MultiplePages } from 'iconoir-react'
import { MAY_BE_RUNNING } from '../../lib/bulkOps'
import type { FileAction } from '../../lib/fileActions'
import { parentPath, transferEntries } from '../../lib/move'
import type { FileEntry } from '../../lib/types'
import { transferPaths } from './transferApi'

const COPY_ACTIONS: FileAction[] = [
  {
    id: 'copy',
    label: 'Copy to…',
    icon: Copy,
    bulk: true,
    Dialog: lazy(() => import('./CopyDialog')),
  },
  {
    id: 'duplicate',
    label: 'Duplicate',
    icon: MultiplePages,
    bulk: true,
    run: async (entries, ctx) => {
      // Search results can come from several folders.
      const folders = new Map<string, FileEntry[]>()
      for (const entry of entries) {
        const folder = parentPath(entry.path)
        folders.set(folder, [...(folders.get(folder) ?? []), entry])
      }
      const failed: string[] = []
      for (const [folder, items] of folders) {
        const result = await transferEntries(items, (paths) => transferPaths('copy', paths, folder, 'rename'))
        failed.push(...result.failed.map((f) => `${f.entry.name} (${f.reason})`))
        failed.push(...result.conflicts.map((e) => `${e.name} (the name is already taken)`))
        // The server may still be busy: start nothing else.
        if (result.failed.some((f) => f.reason === MAY_BE_RUNNING)) break
      }
      void ctx.refresh()
      if (failed.length > 0) throw new Error(`Could not duplicate ${failed.join('; ')}`)
      ctx.reportNotice(`Duplicated ${entries.length === 1 ? entries[0].name : `${entries.length} items`}`)
    },
  },
]

/** Copy and duplicate actions. */
export function useCopyActions(): FileAction[] {
  return COPY_ACTIONS
}
