import { useCallback, useEffect, useState } from 'react'
import { api } from '../api/client'
import { formatDate, formatSize } from '../lib/format'
import { secondaryButton } from '../lib/ui'

interface Snapshot {
  name: string
  size: number
  /** Unix seconds. */
  created_at: number
}

interface BackupList {
  backups: Snapshot[]
  interval_hours: number
  keep: number
}

function schedule({ interval_hours, keep }: BackupList): string {
  const when = interval_hours === 0 ? 'No schedule' : `Every ${interval_hours} h`
  return `${when} · ${keep === 0 ? 'all kept' : `newest ${keep} kept`}`
}

/** Database snapshots, for administrators. Restoring is a server command. */
export default function BackupSettings() {
  const [list, setList] = useState<BackupList | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)

  const load = useCallback(async () => {
    try {
      setList(await api.get<BackupList>('/api/system/backups'))
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to load backups')
    }
  }, [])

  useEffect(() => {
    void load()
  }, [load])

  const backUp = useCallback(async () => {
    setBusy(true)
    setError(null)
    try {
      await api.post('/api/system/backups')
      await load()
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Backup failed')
    } finally {
      setBusy(false)
    }
  }, [load])

  return (
    <section className="border-t border-rule-strong pt-4">
      <h3 className="font-display font-semibold text-[25px] leading-tight">Database backups</h3>
      {list && <p className="text-[14px] text-ink-2 mt-0.5">{schedule(list)}</p>}
      <div className="pt-4 space-y-3">
        {error && (
          <p role="alert" className="text-[14px] text-danger">
            {error}
          </p>
        )}
        <button type="button" onClick={() => void backUp()} disabled={busy} className={secondaryButton}>
          {busy ? 'Backing up…' : 'Back up now'}
        </button>
        {list && list.backups.length === 0 && (
          <p className="text-[14px] text-ink-2">No backups yet</p>
        )}
        {list && list.backups.length > 0 && (
          <ul className="divide-y divide-rule border-t border-rule">
            {list.backups.map((backup) => (
              <li key={backup.name} className="py-2 flex flex-wrap justify-between gap-x-4">
                <code className="font-mono text-[12px] text-ink break-all">{backup.name}</code>
                <span className="font-mono text-[12px] text-ink-2">
                  {formatDate(new Date(backup.created_at * 1000).toISOString())} ·{' '}
                  {formatSize(backup.size)}
                </span>
              </li>
            ))}
          </ul>
        )}
        <p className="text-[13px] text-ink-2">
          Holds accounts, settings and the search index, not your files, trash or versions. To
          restore, stop the server and run <code className="text-ink">rustydrive restore 'name'</code>.
        </p>
      </div>
    </section>
  )
}
