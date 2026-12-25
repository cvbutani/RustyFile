import { useState, type FormEvent } from 'react'
import type { ActionDialogProps } from '../../lib/fileActions'
import { joinPath, parentPath, validateName } from '../../lib/move'
import { field, primaryButton, textButton } from '../../lib/ui'
import Modal from './Modal'
import { canReplace, renamePath } from './renameApi'
import { useMounted } from './useMounted'

export default function RenameDialog({ entries, ctx, onClose }: ActionDialogProps) {
  const [entry] = entries
  const [name, setName] = useState(entry.name)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [confirming, setConfirming] = useState(false)
  const mounted = useMounted()
  const destination = joinPath(parentPath(entry.path), name)

  const dismiss = () => {
    if (!busy) onClose()
  }

  const rename = async (overwrite: boolean) => {
    setBusy(true)
    setError(null)
    try {
      await renamePath(entry.path, destination, overwrite)
    } catch (err) {
      const message = err instanceof Error ? err.message : 'Rename failed'
      const taken = !overwrite && (err as { status?: number }).status === 409
      const replaceable = taken && (await canReplace(entry, destination))
      if (!mounted.current) {
        ctx.reportError(`Could not rename ${entry.name}: ${message}`)
        return
      }
      setBusy(false)
      if (replaceable) setConfirming(true)
      else setError(taken ? `“${name}” already exists` : message)
      return
    }
    // After a change of folder, the selection belongs to the new one.
    if (mounted.current) ctx.clearSelection()
    void ctx.refresh()
    if (mounted.current) onClose()
  }

  const submit = (e: FormEvent) => {
    e.preventDefault()
    if (busy) return
    if (name === entry.name) return onClose()
    const invalid = validateName(name)
    if (invalid) setError(invalid)
    else void rename(false)
  }

  return (
    <Modal title={`Rename ${entry.name}`} onDismiss={dismiss}>
      {confirming ? (
        <>
          <p role="alert" className="text-[15px] break-words">
            A file named “{name}” already exists. Replacing it cannot be undone.
          </p>
          <div className="flex flex-wrap justify-end gap-2">
            <button type="button" autoFocus disabled={busy} onClick={() => setConfirming(false)} className={textButton}>
              Back
            </button>
            <button type="button" disabled={busy} onClick={() => void rename(true)} className={`${primaryButton} !bg-danger`}>
              {busy ? 'Replacing…' : 'Replace'}
            </button>
          </div>
        </>
      ) : (
        <form onSubmit={submit} className="flex flex-col gap-3">
          <input
            type="text"
            value={name}
            onChange={(e) => {
              setName(e.target.value)
              setError(null)
            }}
            onFocus={(e) => {
              // Leave the extension out of the selection, so typing keeps it.
              const dot = entry.is_dir ? -1 : e.target.value.lastIndexOf('.')
              e.target.setSelectionRange(0, dot > 0 ? dot : e.target.value.length)
            }}
            readOnly={busy}
            data-autofocus
            autoComplete="off"
            spellCheck={false}
            aria-label="New name"
            aria-invalid={error !== null}
            className={field}
          />
          {error && (
            <p role="alert" className="text-[14px] text-danger break-words">
              {error}
            </p>
          )}
          <div className="flex justify-end gap-2">
            <button type="button" disabled={busy} onClick={onClose} className={textButton}>
              Cancel
            </button>
            <button type="submit" disabled={busy} className={primaryButton}>
              {busy ? 'Renaming…' : 'Rename'}
            </button>
          </div>
        </form>
      )}
    </Modal>
  )
}
