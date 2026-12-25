import { useCallback, useEffect, useState } from 'react'
import { Refresh, Trash, Undo } from 'iconoir-react'
import { api, ApiClientError } from '../api/client'
import { formatDate, formatSize } from '../lib/format'
import type { FileEntry } from '../lib/types'
import Loading from '../components/Loading'
import TypeTile from '../components/TypeTile'
import { iconButton, meta, pageTitle } from '../lib/ui'

interface TrashEntry {
  id: number
  original_path: string
  is_dir: boolean
  size_bytes: number | null
  trashed_at: number
}

function formatUnix(seconds: number): string {
  return formatDate(new Date(seconds * 1000).toISOString())
}

export default function TrashPage() {
  const [entries, setEntries] = useState<TrashEntry[]>([])
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState<string | null>(null)

  const load = useCallback(async () => {
    setError(null)
    try {
      const res = await api.get<{ entries: TrashEntry[] }>('/api/trash')
      setEntries(res.entries)
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to load trash')
    } finally {
      setLoading(false)
    }
  }, [])

  useEffect(() => {
    void load()
  }, [load])

  const handleRestore = useCallback(
    async (entry: TrashEntry, rename = false) => {
      setError(null)
      try {
        await api.post(`/api/trash/${entry.id}/restore${rename ? '?rename=true' : ''}`)
        setEntries((prev) => prev.filter((e) => e.id !== entry.id))
      } catch (err) {
        if (!rename && err instanceof ApiClientError && err.status === 409) {
          if (window.confirm('The original path already exists. Restore under a new name?')) {
            await handleRestore(entry, true)
          }
          return
        }
        setError(err instanceof Error ? err.message : 'Failed to restore')
      }
    },
    [],
  )

  const handlePurge = useCallback(async (entry: TrashEntry) => {
    if (!window.confirm(`Permanently delete "${entry.original_path}"? This cannot be undone.`)) {
      return
    }
    setError(null)
    try {
      await api.delete(`/api/trash/${entry.id}`)
      setEntries((prev) => prev.filter((e) => e.id !== entry.id))
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to delete')
    }
  }, [])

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
          <button
            type="button"
            onClick={() => void load()}
            className={iconButton}
            aria-label="Refresh trash"
            title="Refresh"
          >
            <Refresh width={20} height={20} strokeWidth={1.8} />
          </button>
        </header>

        {error && (
          <div role="alert" className="text-[14px] text-danger">
            {error}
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
                      className={iconButton}
                      aria-label={`Restore ${entry.original_path}`}
                      title="Restore"
                    >
                      <Undo width={20} height={20} strokeWidth={1.8} />
                    </button>
                    <button
                      type="button"
                      onClick={() => void handlePurge(entry)}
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
