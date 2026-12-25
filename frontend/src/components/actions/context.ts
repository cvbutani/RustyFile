import { createContext, useContext } from 'react'
import type { FileEntry } from '../../lib/types'
import type { FileAction } from '../../lib/fileActions'

export interface FileActionsValue {
  actions: FileAction[]
  invoke: (action: FileAction, entries: FileEntry[]) => void
}

/** Without a provider there are no actions, so no menu renders. */
export const FileActionsContext = createContext<FileActionsValue>({
  actions: [],
  invoke: () => {},
})

export const useFileActions = () => useContext(FileActionsContext)
