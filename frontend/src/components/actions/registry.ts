import { useMemo } from 'react'
import type { FileAction } from '../../lib/fileActions'
import { useRenameActions } from './useRenameActions'
import { useStarActions } from './useStarActions'
import { useVersionActions } from './useVersionActions'

/** Every per-file action, in menu order. Called once per view, not per row. */
export function useFileActionRegistry(): FileAction[] {
  const star = useStarActions()
  const rename = useRenameActions()
  const versions = useVersionActions()
  return useMemo(() => [...star, ...rename, ...versions], [star, rename, versions])
}
