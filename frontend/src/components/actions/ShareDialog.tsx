import { useRef, useState, type FormEvent } from 'react'
import { Link } from 'react-router'
import { api } from '../../api/client'
import { copyFromField } from '../../lib/clipboard'
import type { ActionDialogProps } from '../../lib/fileActions'
import { EXPIRY_CHOICES, parseLimit, shareLink, type CreatedShare, type NewShare } from '../../lib/shares'
import { field, ledgerLabel, primaryButton, textButton } from '../../lib/ui'
import Modal from './Modal'
import { useMounted } from './useMounted'

export default function ShareDialog({ entries, ctx, onClose }: ActionDialogProps) {
  const [entry] = entries
  const [password, setPassword] = useState('')
  const [hours, setHours] = useState('')
  const [limit, setLimit] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [link, setLink] = useState<string | null>(null)
  const [copied, setCopied] = useState(false)
  const linkRef = useRef<HTMLInputElement>(null)
  const mounted = useMounted()

  const create = async (e: FormEvent) => {
    e.preventDefault()
    if (busy) return
    const maxDownloads = parseLimit(limit)
    if (maxDownloads === undefined) {
      setError('The download limit must be a whole number of at least 1')
      return
    }
    setBusy(true)
    setError(null)
    const body: NewShare = { path: entry.path }
    if (password) body.password = password
    if (hours) body.expires_in_hours = Number(hours)
    if (maxDownloads) body.max_downloads = maxDownloads
    try {
      const share = await api.post<CreatedShare>('/api/shares', body)
      if (mounted.current) setLink(shareLink(window.location.origin, share.token))
    } catch (err) {
      const message = err instanceof Error ? err.message : 'Could not create the link'
      if (mounted.current) setError(message)
      else ctx.reportError(message)
    }
    if (mounted.current) setBusy(false)
  }

  return (
    <Modal title={`Share ${entry.name}`} onDismiss={() => !busy && onClose()}>
      {link ? (
        <>
          <p className="text-[15px]">
            Anyone with this link can view and download. Copy it now: it cannot be shown again.
          </p>
          <input ref={linkRef} readOnly value={link} aria-label="Share link" className={field} />
          <div className="flex flex-wrap items-center justify-end gap-2">
            <Link to="/shares" onClick={onClose} className={`${textButton} mr-auto`}>
              All links
            </Link>
            <button type="button" onClick={onClose} className={textButton}>
              Done
            </button>
            <button
              type="button"
              data-autofocus
              autoFocus
              onClick={() => {
                if (linkRef.current) void copyFromField(linkRef.current).then(setCopied)
              }}
              className={primaryButton}
            >
              {copied ? 'Copied' : 'Copy link'}
            </button>
          </div>
        </>
      ) : (
        <form onSubmit={(e) => void create(e)} className="flex flex-col gap-3">
          <label className="flex flex-col gap-1">
            <span className={ledgerLabel}>Password (optional)</span>
            <input
              type="password"
              autoComplete="new-password"
              value={password}
              onChange={(e) => setPassword(e.target.value)}
              className={field}
            />
          </label>
          <label className="flex flex-col gap-1">
            <span className={ledgerLabel}>Expires after</span>
            <select value={hours} onChange={(e) => setHours(e.target.value)} className={field}>
              {EXPIRY_CHOICES.map((choice) => (
                <option key={choice.label} value={choice.hours ?? ''}>
                  {choice.label}
                </option>
              ))}
            </select>
          </label>
          <label className="flex flex-col gap-1">
            <span className={ledgerLabel}>Download limit (optional)</span>
            <input
              type="text"
              inputMode="numeric"
              value={limit}
              onChange={(e) => setLimit(e.target.value)}
              className={field}
            />
          </label>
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
              {busy ? 'Creating…' : 'Create link'}
            </button>
          </div>
        </form>
      )}
    </Modal>
  )
}
