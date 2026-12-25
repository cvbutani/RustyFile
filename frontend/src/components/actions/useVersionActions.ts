import { ClockRotateRight } from 'iconoir-react'
import type { FileAction } from '../../lib/fileActions'
import VersionsPanel from './VersionsPanel'

const ACTIONS: FileAction[] = [
  {
    id: 'versions',
    label: 'Versions',
    icon: ClockRotateRight,
    appliesTo: (entries) => entries.every((e) => !e.is_dir),
    Dialog: VersionsPanel,
  },
]

/** File version actions. The returned array keeps its identity between renders. */
export function useVersionActions(): FileAction[] {
  return ACTIONS
}
