import { useEffect, useRef, useState } from 'react'
import { useLocation } from 'react-router'
import { HardDrive } from 'iconoir-react'
import { api } from '../api/client'
import { formatSize } from '../lib/format'
import { ledgerLabel, meta } from '../lib/ui'

interface DiskSpace {
  disk_total_bytes?: number
  disk_free_bytes?: number
}

/** Shortest time between two requests, however many changes arrive. */
const MIN_REFETCH_MS = 5000

export default function StorageMeter() {
  const [disk, setDisk] = useState<{ total: number; free: number } | null>(null)
  const [changes, setChanges] = useState(0)
  const { pathname } = useLocation()
  const fetchedAt = useRef(0)

  useEffect(() => {
    const onChange = () => setChanges((n) => n + 1)
    window.addEventListener('rustyfile:files-changed', onChange)
    return () => window.removeEventListener('rustyfile:files-changed', onChange)
  }, [])

  // Refetch on navigation and file changes. A trigger that comes too soon is
  // delayed, not dropped, so the last change is always picked up.
  useEffect(() => {
    const timer = window.setTimeout(
      () => {
        fetchedAt.current = Date.now()
        api
          .get<DiskSpace>('/api/system/disk')
          .then(({ disk_total_bytes: total, disk_free_bytes: free }) => {
            if (total && free !== undefined) setDisk({ total, free })
          })
          // The meter is informational: on failure it keeps what it shows.
          .catch(() => {})
      },
      Math.max(0, fetchedAt.current + MIN_REFETCH_MS - Date.now()),
    )
    return () => window.clearTimeout(timer)
  }, [pathname, changes])

  const percent = disk ? Math.round(((disk.total - disk.free) / disk.total) * 100) : null

  return (
    <div className="px-5 py-4 border-t border-rule">
      <div className="flex items-center justify-between mb-2">
        <div className="flex items-center gap-2 text-ink-2">
          <HardDrive width={14} height={14} strokeWidth={1.8} />
          <span className={ledgerLabel}>Storage</span>
        </div>
        <span className={meta}>{percent ?? '--'}%</span>
      </div>
      <div
        {...(percent !== null && {
          role: 'meter',
          'aria-label': 'Disk space used',
          'aria-valuemin': 0,
          'aria-valuemax': 100,
          'aria-valuenow': percent,
        })}
        className="h-1.5 w-full rounded-[2px] bg-sunken"
      >
        <div className="h-full rounded-[2px] bg-accent" style={{ width: `${percent ?? 0}%` }} />
      </div>
      <p className={`${meta} mt-1.5`}>
        {disk ? `${formatSize(disk.free)} free of ${formatSize(disk.total)}` : '-- / --'}
      </p>
    </div>
  )
}
