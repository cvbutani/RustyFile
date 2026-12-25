import { useCallback, useEffect, useState } from 'react'
import { Refresh, Trash, Undo } from 'iconoir-react'
import { api, ApiClientError } from '../api/client'
import { formatDate, formatSize } from '../lib/format'
import { restoreEntries, sortResults, type TrashResult } from '../lib/trashBulk'
import type { FileEntry } from '../lib/types'
import Loading from '../components/Loading'
import TypeTile from '../components/TypeTile'
import { dangerButton, iconButton, ledgerLabel, meta, pageTitle, secondaryButton, textButton } from '../lib/ui'

interface TrashEntry {
  id: number
  original_path: string
  is_dir: boolean
  size_bytes: number | null
  trashed_at: number
}

/** Most failures listed by name in the error message. */
const LISTED_FAILURES = 5

function formatUnix(seconds: number): string {
  return formatDate(new Date(seconds * 1000).toISOString())
}

function plural(count: number): string {
  return count === 1 ? '1 item' : `${count} items`
}

/** "3 items could not be restored: a (why), b (why), …" */
function describeFailures(action: string, failed: TrashResult[], entries: TrashEntry[]): string {
  const paths = new Map(entries.map((e) => [e.id, e.original_path]))
  const listed = failed
    .slice(0, LISTED_FAILURES)
    .map((r) => `${paths.get(r.id) ?? `entry ${r.id}`} (${r.error ?? `error ${r.status}`})`)
  if (failed.length > LISTED_FAILURES) listed.push('…')
  return `${plural(failed.length)} could not be ${action}: ${listed.join(', ')}`
}

export default function TrashPage() {
  const [entries, setEntries] = useState<TrashEntry[]>([])
  const [selected, setSelected] = useState<ReadonlySet<number>>(new Set())
  const [loading, setLoading] = useState(true)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)

  /** Reloads the list without clearing the error on screen. */
  const reload = useCallback(async () => {
    try {
      const res = await api.get<{ entries: TrashEntry[] }>('/api/trash')
      setEntries(res.entries)
      const present = new Set(res.entries.map((e) => e.id))
      setSelected((prev) => new Set([...prev].filter((id) => present.has(id))))
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to load trash')
    } finally {
      setLoading(false)
    }
  }, [])

  const refresh = useCallback(() => {
    setError(null)
    void reload()
  }, [reload])

  useEffect(() => {
    void reload()
  }, [reload])

  const forget = useCallback((ids: number[]) => {
    const gone = new Set(ids)
    setEntries((prev) => prev.filter((e) => !gone.has(e.id)))
    setSelected((prev) => new Set([...prev].filter((id) => !gone.has(id))))
  }, [])

  const toggle = useCallback((id: number) => {
    setSelected((prev) => {
      const next = new Set(prev)
      if (!next.delete(id)) next.add(id)
      return next
    })
  }, [])

  /** Says why an entry the user acted on is no longer there. */
  const reportGone = useCallback(
    async (err: unknown, fallback: string) => {
      if (err instanceof ApiClientError && err.status === 404) {
        setError(`${err.message}. It may have been permanently deleted already.`)
        await reload()
        return
      }
      setError(err instanceof Error ? err.message : fallback)
    },
    [reload],
  )

  const handleRestore = useCallback(
    async (entry: TrashEntry, rename = false) => {
      setError(null)
      try {
        await api.post(`/api/trash/${entry.id}/restore${rename ? '?rename=true' : ''}`)
        forget([entry.id])
      } catch (err) {
        if (!rename && err instanceof ApiClientError && err.status === 409) {
          if (window.confirm('The original path already exists. Restore under a new name?')) {
            await handleRestore(entry, true)
          }
          return
        }
        await reportGone(err, 'Failed to restore')
      }
    },
    [forget, reportGone],
  )

  const handlePurge = useCallback(
    async (entry: TrashEntry) => {
      if (!window.confirm(`Permanently delete "${entry.original_path}"? This cannot be undone.`)) {
        return
      }
      setError(null)
      try {
        await api.delete(`/api/trash/${entry.id}`)
        forget([entry.id])
      } catch (err) {
        await reportGone(err, 'Failed to delete')
      }
    },
    [forget, reportGone],
  )

  const handleRestoreSelected = async () => {
    setError(null)
    setBusy(true)
    const post = (body: { ids: number[]; rename: boolean }) =>
      api.post<{ results: TrashResult[] }>('/api/trash/restore', body)
    // In the order shown, so results read like the list.
    const ids = entries.filter((e) => selected.has(e.id)).map((e) => e.id)
    const first = sortResults(await restoreEntries(post, ids, false))
    const { conflicts } = first
    let { done, gone, failed } = first

    if (
      conflicts.length > 0 &&
      window.confirm(
        `The original path of ${plural(conflicts.length)} already exists. Restore under a new name?`,
      )
    ) {
      const retry = sortResults(await restoreEntries(post, conflicts, true))
      done = done.concat(retry.done)
      gone = gone.concat(retry.gone)
      failed = failed.concat(retry.failed)
    }

    const messages = []
    if (gone.length > 0) {
      messages.push(`${plural(gone.length)} could not be restored: no longer in the trash.`)
    }
    if (failed.length > 0) messages.push(describeFailures('restored', failed, entries))
    setError(messages.join(' ') || null)
    forget(done.concat(gone))
    await reload()
    setBusy(false)
  }

  const handleEmpty = async () => {
    if (
      !window.confirm(
        'Permanently delete everything in the trash? This includes anything not shown yet and cannot be undone.',
      )
    ) {
      return
    }
    setError(null)
    setBusy(true)
    try {
      const res = await api.delete<{ results: TrashResult[] }>('/api/trash')
      // 404: something else deleted it first, which is what was asked for.
      const { failed } = sortResults(res.results)
      if (failed.length > 0) {
        setError(describeFailures('deleted', failed, entries))
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to empty the trash')
    }
    await reload()
    setBusy(false)
  }

  const allSelected = entries.length > 0 && selected.size === entries.length

  return (
    <div className="flex-1 overflow-y-auto p-4 md:p-8">
      <div className="max-w-[840px] mx-auto space-y-4">
        <header className="flex items-center justify-between gap-3">
          <div>
            <h2 className={pageTitle}>Trash</h2>
            <p className="text-[15px] text-ink-2 mt-2">
              Deleted items are kept until the retention period expires.
            </p>
          </div>
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={refresh}
              disabled={busy}
              className={iconButton}
              aria-label="Refresh trash"
              title="Refresh"
            >
              <Refresh width={20} height={20} strokeWidth={1.8} />
            </button>
            <button
              type="button"
              onClick={() => void handleEmpty()}
              disabled={busy || entries.length === 0}
              className={dangerButton}
            >
              <Trash width={18} height={18} strokeWidth={1.8} />
              Empty trash
            </button>
          </div>
        </header>

        {error && (
          <div role="alert" className="text-[14px] text-danger break-words">
            {error}
          </div>
        )}

        {entries.length > 0 && (
          <div className="flex flex-wrap items-center gap-2 min-h-10">
            <label className="flex items-center gap-3 mr-auto">
              <input
                type="checkbox"
                checked={allSelected}
                disabled={busy}
                onChange={() => setSelected(new Set(allSelected ? [] : entries.map((e) => e.id)))}
                className="size-4 accent-accent"
              />
              <span className={ledgerLabel}>
                {selected.size > 0 ? `${selected.size} selected` : 'Select all'}
              </span>
            </label>
            {selected.size > 0 && (
              <>
                <button type="button" onClick={() => setSelected(new Set())} disabled={busy} className={textButton}>
                  None
                </button>
                <button
                  type="button"
                  onClick={() => void handleRestoreSelected()}
                  disabled={busy}
                  className={secondaryButton}
                >
                  <Undo width={18} height={18} strokeWidth={1.8} />
                  Restore selected
                </button>
              </>
            )}
          </div>
        )}

        <div className="border-t border-rule">
          {loading ? (
            <Loading fill={false} />
          ) : entries.length === 0 ? (
            <p className="py-12 text-center font-display font-semibold text-[30px]">Trash is empty</p>
          ) : (
            <ul>
              {entries.map((entry) => {
                const name = entry.original_path.split('/').pop() ?? entry.original_path
                return (
                  <li key={entry.id} className="min-h-[68px] py-2 flex items-center gap-3 border-b border-rule">
                    <input
                      type="checkbox"
                      checked={selected.has(entry.id)}
                      disabled={busy}
                      onChange={() => toggle(entry.id)}
                      className="size-4 shrink-0 accent-accent"
                      aria-label={`Select ${entry.original_path}`}
                    />
                    <TypeTile
                      entry={{
                        name,
                        path: entry.original_path,
                        is_dir: entry.is_dir,
                        extension: name.includes('.') ? (name.split('.').pop() ?? null) : null,
                        mime_type: null,
                        size: entry.size_bytes ?? 0,
                        modified: '',
                      } as FileEntry}
                    />
                    <div className="min-w-0 flex-1">
                      <div className="text-[16px] font-medium truncate">{name}</div>
                      <div className={`${meta} truncate`}>{entry.original_path}</div>
                      <div className={meta}>
                        {entry.is_dir ? 'Folder' : formatSize(entry.size_bytes ?? 0)} · Deleted{' '}
                        {formatUnix(entry.trashed_at)}
                      </div>
                    </div>
                    <button
                      type="button"
                      onClick={() => void handleRestore(entry)}
                      disabled={busy}
                      className={iconButton}
                      aria-label={`Restore ${entry.original_path}`}
                      title="Restore"
                    >
                      <Undo width={20} height={20} strokeWidth={1.8} />
                    </button>
                    <button
                      type="button"
                      onClick={() => void handlePurge(entry)}
                      disabled={busy}
                      className={`${iconButton} !text-danger`}
                      aria-label={`Delete ${entry.original_path} permanently`}
                      title="Delete forever"
                    >
                      <Trash width={20} height={20} strokeWidth={1.8} />
                    </button>
                  </li>
                )
              })}
            </ul>
          )}
        </div>
      </div>
    </div>
  )
}
