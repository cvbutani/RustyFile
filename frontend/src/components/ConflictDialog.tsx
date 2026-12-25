import { useState } from 'react'
import type { Conflict } from '../lib/upload'
import { primaryButton, secondaryButton, textButton } from '../lib/ui'
import Modal from './actions/Modal'

interface ConflictDialogProps {
  name: string
  folder: string
  /** Offer to answer for the rest of the batch. */
  canApplyToAll: boolean
  canReplace: boolean
  onChoose: (choice: Conflict, applyToAll: boolean) => void
}

export default function ConflictDialog({ name, folder, canApplyToAll, canReplace, onChoose }: ConflictDialogProps) {
  const [applyToAll, setApplyToAll] = useState(false)
  const choose = (choice: Conflict) => onChoose(choice, applyToAll)

  return (
    // Dismissing skips this one file only, which changes nothing on the server.
    <Modal title="Name already taken" onDismiss={() => onChoose('fail', false)}>
      <p className="text-[15px] break-words">
        <strong>{name}</strong> already exists in <span className="font-mono">/{folder}</span>.
      </p>
      {canApplyToAll && (
        <label className="flex items-center gap-2 text-[14px] text-ink-2">
          <input type="checkbox" checked={applyToAll} onChange={(e) => setApplyToAll(e.target.checked)} />
          Apply to all conflicts in this upload
        </label>
      )}
      <div className="flex flex-wrap justify-end gap-2">
        <button onClick={() => choose('fail')} className={textButton} data-autofocus>
          Skip
        </button>
        {canReplace && (
          <button onClick={() => choose('replace')} className={secondaryButton}>
            Replace
          </button>
        )}
        <button onClick={() => choose('rename')} className={primaryButton}>
          Keep both
        </button>
      </div>
    </Modal>
  )
}
