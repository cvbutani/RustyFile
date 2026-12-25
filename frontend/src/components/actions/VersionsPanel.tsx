import { useEffect, useId, useLayoutEffect, useRef, useState } from 'react'
import { Download, Xmark } from 'iconoir-react'
import { api } from '../../api/client'
import type { ActionDialogProps } from '../../lib/fileActions'
import { formatDate, formatSize } from '../../lib/format'
import { iconButton, meta, primaryButton, secondaryButton, textButton } from '../../lib/ui'
import {
  versionDownloadUrl,
  versionListUrl,
  versionRestoreUrl,
  type FileVersion,
  type VersionList,
} from '../../lib/versions'
import Loading from '../Loading'

const message = (err: unknown, fallback: string) => (err instanceof Error ? err.message : fallback)

/** Modal listing the earlier versions of one file, to download or restore. */
export default function VersionsPanel({ entries, ctx, onClose }: ActionDialogProps) {
  const entry = entries[0]
  const dialogRef = useRef<HTMLDialogElement>(null)
  const mounted = useRef(false)
  const titleId = useId()

  const [versions, setVersions] = useState<FileVersion[] | null>(null)
  const [loadError, setLoadError] = useState('')
  const [attempt, setAttempt] = useState(0)
  const [confirming, setConfirming] = useState<number | null>(null)
  const [cancelled, setCancelled] = useState<number | null>(null)
  const [restoring, setRestoring] = useState(false)
  const [restoreError, setRestoreError] = useState('')

  useLayoutEffect(() => {
    const dialog = dialogRef.current
    mounted.current = true
    dialog?.showModal()
    return () => {
      mounted.current = false
      dialog?.close()
    }
  }, [])

  useEffect(() => {
    const controller = new AbortController()
    api
      .get<VersionList>(versionListUrl(entry.path), controller.signal)
      .then((res) => setVersions(res.versions))
      .catch((err) => {
        if (!controller.signal.aborted) setLoadError(message(err, 'Could not load versions'))
      })
    return () => controller.abort()
  }, [entry.path, attempt])

  const retry = () => {
    setLoadError('')
    setAttempt((n) => n + 1)
  }

  const restore = async (v: FileVersion) => {
    setRestoring(true)
    setRestoreError('')
    try {
      await api.post(versionRestoreUrl(v.id))
    } catch (err) {
      const text = message(err, 'Could not restore this version')
      // The panel may have been closed while the request was running.
      if (!mounted.current) return ctx.reportError(`${entry.name}: ${text}`)
      setRestoreError(text)
      setRestoring(false)
      return
    }
    ctx.reportNotice(`Restored version ${v.version} of ${entry.name}`)
    if (mounted.current) onClose()
    await ctx.refresh()
  }

  return (
    <dialog
      ref={dialogRef}
      aria-labelledby={titleId}
      // A restore in progress keeps the panel open, so that its outcome is seen.
      onCancel={(e) => {
        if (restoring) e.preventDefault()
      }}
      onClose={(e) => {
        // StrictMode closes and reopens on mount; that late event is not a dismissal.
        if (!e.currentTarget.open) onClose()
      }}
      className="m-auto w-[calc(100%-2rem)] max-w-lg max-h-[85dvh] flex-col rounded-[14px] border border-rule-strong bg-surface p-0 text-ink shadow-lg backdrop:bg-black/50 open:flex"
    >
      <div className="flex items-start gap-3 border-b border-rule py-3 pl-4 pr-2">
        <div className="flex-1 min-w-0">
          <h2 id={titleId} className="font-display font-semibold text-[22px] leading-tight">
            Versions
          </h2>
          <p className={`${meta} break-all`}>{entry.path}</p>
        </div>
        <button
          type="button"
          className={iconButton}
          onClick={() => dialogRef.current?.close()}
          disabled={restoring}
          aria-label="Close"
          title="Close"
        >
          <Xmark width={20} height={20} strokeWidth={1.8} />
        </button>
      </div>

      <div className="min-h-0 overflow-y-auto">
        {loadError ? (
          <div className="flex flex-col items-center gap-3 px-4 py-10 text-center">
            <p role="alert" className="text-[14px] text-danger">{loadError}</p>
            <button type="button" className={secondaryButton} onClick={retry}>
              Try again
            </button>
          </div>
        ) : versions === null ? (
          <Loading label="Loading versions" fill={false} />
        ) : versions.length === 0 ? (
          <p className="px-4 py-10 text-center text-[15px] text-ink-2">
            No earlier versions of this file yet.
          </p>
        ) : (
          <ul>
            {versions.map((v) => {
              const saved = formatDate(new Date(v.created_at * 1000).toISOString())
              return (
                <li key={v.id} className="border-b border-rule last:border-b-0 px-4 py-3">
                  <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
                    <div className="flex-1 min-w-32">
                      <p className="text-[15px] font-semibold">Version {v.version}</p>
                      <p className={meta}>
                        {formatSize(v.size_bytes)} · replaced {saved}
                      </p>
                    </div>
                    <a
                      href={versionDownloadUrl(v.id)}
                      download
                      className={iconButton}
                      aria-label={`Download version ${v.version}`}
                      title="Download"
                    >
                      <Download width={18} height={18} strokeWidth={1.8} />
                    </a>
                    {confirming !== v.id && (
                      <button
                        type="button"
                        className={secondaryButton}
                        autoFocus={cancelled === v.id}
                        disabled={restoring}
                        onClick={() => {
                          setConfirming(v.id)
                          setRestoreError('')
                        }}
                        aria-label={`Restore version ${v.version}`}
                      >
                        Restore
                      </button>
                    )}
                  </div>
                  {confirming === v.id && (
                    <div role="group" aria-label={`Confirm restoring version ${v.version}`} className="mt-3">
                      <p className="text-[14px] text-ink-2">
                        Replace the current file with version {v.version}? The current content is kept
                        as a version, so you can restore it again.
                      </p>
                      {restoreError && (
                        <p role="alert" className="mt-2 text-[14px] text-danger">{restoreError}</p>
                      )}
                      <div className="mt-3 flex flex-wrap justify-end gap-2">
                        <button
                          type="button"
                          className={textButton}
                          autoFocus
                          disabled={restoring}
                          onClick={() => {
                            setConfirming(null)
                            setCancelled(v.id)
                          }}
                        >
                          Cancel
                        </button>
                        <button
                          type="button"
                          className={primaryButton}
                          disabled={restoring}
                          onClick={() => void restore(v)}
                        >
                          {restoring ? 'Restoring…' : `Restore version ${v.version}`}
                        </button>
                      </div>
                    </div>
                  )}
                </li>
              )
            })}
          </ul>
        )}
      </div>
    </dialog>
  )
}
