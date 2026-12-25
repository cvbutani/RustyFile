import { useMemo } from 'react'
import type { FileAction } from '../../lib/fileActions'
import { useCopyActions } from './useCopyActions'
import { useRenameActions } from './useRenameActions'
import { useShareActions } from './useShareActions'
import { useStarActions } from './useStarActions'
import { useVersionActions } from './useVersionActions'

/** Every per-file action, in menu order. Called once per view, not per row. */
export function useFileActionRegistry(): FileAction[] {
  const star = useStarActions()
  const rename = useRenameActions()
  const copy = useCopyActions()
  const versions = useVersionActions()
  const share = useShareActions()
  return useMemo(
    () => [...star, ...share, ...rename, ...copy, ...versions],
    [star, share, rename, copy, versions],
  )
}
