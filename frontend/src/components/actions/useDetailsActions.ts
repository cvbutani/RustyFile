import { lazy, useMemo } from 'react'
import { ChatBubble } from 'iconoir-react'
import type { FileAction } from '../../lib/fileActions'
import { reloadTags } from '../tags/store'

const DetailsDialog = lazy(() => import('./DetailsDialog'))

/** Tags and comments of one file or folder. */
export function useDetailsActions(): FileAction[] {
  return useMemo(
    () => [
      {
        id: 'details',
        label: () => 'Tags and comments',
        icon: ChatBubble,
        onMenuOpen: () => void reloadTags(),
        Dialog: DetailsDialog,
      },
    ],
    [],
  )
}
