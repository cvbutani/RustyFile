import { lazy } from 'react'
import { Link as LinkIcon } from 'iconoir-react'
import type { FileAction } from '../../lib/fileActions'

const actions: FileAction[] = [
  {
    id: 'share',
    label: 'Share link',
    icon: LinkIcon,
    appliesTo: (entries) => entries.length === 1,
    Dialog: lazy(() => import('./ShareDialog')),
  },
]

export function useShareActions(): FileAction[] {
  return actions
}
