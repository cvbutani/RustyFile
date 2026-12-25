import { lazy } from 'react'
import { EditPencil, FolderSettings } from 'iconoir-react'
import type { FileAction } from '../../lib/fileActions'

const RENAME_ACTIONS: FileAction[] = [
  {
    id: 'rename',
    label: 'Rename',
    icon: EditPencil,
    appliesTo: (entries) => entries.length === 1,
    Dialog: lazy(() => import('./RenameDialog')),
  },
  {
    id: 'move',
    label: 'Move',
    icon: FolderSettings,
    bulk: true,
    Dialog: lazy(() => import('./MoveDialog')),
  },
]

/** Rename and move actions. */
export function useRenameActions(): FileAction[] {
  return RENAME_ACTIONS
}
