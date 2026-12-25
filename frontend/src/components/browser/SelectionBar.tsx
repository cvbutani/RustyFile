import { Trash, Download, Xmark } from 'iconoir-react'
import type { FileEntry } from '../../lib/types'
import { actionLabel, applicableActions } from '../../lib/fileActions'
import { useFileActions } from '../actions/context'
import { iconButton, ledgerLabel, primaryButton, secondaryButton, textButton } from '../../lib/ui'

interface SelectionBarProps {
  count: number
  /** Null when not every selected item is loaded; bulk actions are then hidden. */
  entries: FileEntry[] | null
  onSelectAll: () => void
  onClear: () => void
  onDownloadZip: () => void
  onDelete: () => void
  deleting: boolean
}

export default function SelectionBar({
  count,
  entries,
  onSelectAll,
  onClear,
  onDownloadZip,
  onDelete,
  deleting,
}: SelectionBarProps) {
  const { actions, invoke } = useFileActions()

  return (
    <div className="bg-surface border-b border-rule px-4 py-2 flex flex-wrap items-center gap-1">
      <span className={`${ledgerLabel} mr-2`}>{count} selected</span>
      <button onClick={onSelectAll} className={textButton}>
        All
      </button>
      <button onClick={onClear} className={textButton}>
        None
      </button>
      <div className="ml-auto flex flex-wrap justify-end items-center gap-2">
        {entries &&
          applicableActions(actions, entries, true).map((action) => (
            <button
              key={action.id}
              onClick={() => invoke(action, entries)}
              className={`${secondaryButton} ${action.danger ? '!text-danger' : ''}`}
            >
              <action.icon width={18} height={18} strokeWidth={1.8} />
              {actionLabel(action, entries)}
            </button>
          ))}
        <button onClick={onDownloadZip} className={secondaryButton}>
          <Download width={18} height={18} strokeWidth={1.8} />
          Download ZIP
        </button>
        <button onClick={onDelete} disabled={deleting} className={`${primaryButton} !bg-danger`}>
          <Trash width={18} height={18} strokeWidth={1.8} />
          {deleting ? 'Deleting…' : 'Delete'}
        </button>
        <button onClick={onClear} className={iconButton} title="Cancel selection" aria-label="Cancel selection">
          <Xmark width={18} height={18} strokeWidth={1.8} />
        </button>
      </div>
    </div>
  )
}
