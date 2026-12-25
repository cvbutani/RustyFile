import { useEffect, useState } from 'react'
import { HardDrive } from 'iconoir-react'
import { api } from '../api/client'
import { formatSize } from '../lib/format'
import { ledgerLabel, meta } from '../lib/ui'

interface DiskSpace {
  disk_total_bytes?: number
  disk_free_bytes?: number
}

export default function StorageMeter() {
  const [disk, setDisk] = useState<{ total: number; free: number } | null>(null)

  useEffect(() => {
    const controller = new AbortController()
    api
      // `disk_only` skips the server's walk over every file.
      .get<DiskSpace>('/api/system/stats?disk_only=true', controller.signal)
      .then(({ disk_total_bytes: total, disk_free_bytes: free }) => {
        if (total && free !== undefined) setDisk({ total, free })
      })
      // The meter is informational: on failure it keeps its placeholder.
      .catch(() => {})
    return () => controller.abort()
  }, [])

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
        role="meter"
        aria-label="Disk space used"
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={percent ?? 0}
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
