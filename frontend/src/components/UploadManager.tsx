import { Pause, Play } from 'iconoir-react'
import type { UploadItem } from '../hooks/useTusUpload'
import { formatSize } from '../lib/format'
import { iconButton, ledgerLabel, meta, textButton } from '../lib/ui'
import PourLine, { type PourState } from './PourLine'

interface UploadManagerProps {
  items: UploadItem[]
  onPause: (id: string) => void
  onResume: (id: string) => void
  onClear: () => void
}

function formatSpeed(bytesPerSec: number): string {
  if (bytesPerSec <= 0) return ''
  if (bytesPerSec < 1024 * 1024) return `${(bytesPerSec / 1024).toFixed(0)} KB/s`
  return `${(bytesPerSec / (1024 * 1024)).toFixed(1)} MB/s`
}

const STATES: Record<UploadItem['status'], { pour: PourState; label: string; color: string }> = {
  queued: { pour: 'queued', label: 'Queued', color: 'text-ink-2' },
  uploading: { pour: 'uploading', label: 'Uploading', color: 'text-accent' },
  paused: { pour: 'paused', label: 'Paused', color: 'text-warning' },
  complete: { pour: 'complete', label: 'Uploaded', color: 'text-ok' },
  error: { pour: 'failed', label: 'Failed', color: 'text-danger' },
}

export default function UploadManager({ items, onPause, onResume, onClear }: UploadManagerProps) {
  if (items.length === 0) return null

  const completed = items.filter((i) => i.status === 'complete').length
  const allDone = items.every((i) => i.status === 'complete' || i.status === 'error')

  return (
    <div className="bg-surface border-b border-rule px-4 md:px-6 py-2 max-h-[40vh] overflow-y-auto shrink-0">
      <div className="flex items-center justify-between h-10">
        <p className={ledgerLabel}>
          Uploads · {completed}/{items.length}
        </p>
        {allDone && (
          <button onClick={onClear} className={textButton}>
            Clear
          </button>
        )}
      </div>

      <ul className="divide-y divide-rule">
        {items.map((item) => {
          const state = STATES[item.status]
          return (
            <li key={item.id} className="flex items-center gap-3 py-2">
              <div className="min-w-0 flex-1 space-y-1.5">
                <div className="flex items-baseline gap-3">
                  <span className="truncate flex-1 text-[15px] font-medium text-ink" title={item.name}>
                    {item.name}
                  </span>
                  <span className={meta}>{item.progress}%</span>
                </div>
                <PourLine progress={item.progress} state={state.pour} />
                <div className="flex flex-wrap gap-x-3">
                  <span className={`font-mono text-[11px] font-medium uppercase tracking-[0.085em] ${state.color}`}>{state.label}</span>
                  <span className={meta}>{formatSize(item.size)}</span>
                  {item.status === 'uploading' && item.speed > 0 && (
                    <span className={meta}>{formatSpeed(item.speed)}</span>
                  )}
                </div>
                {item.status === 'error' && item.error && (
                  <p role="alert" className="text-[13px] text-danger break-words">
                    {item.error}
                  </p>
                )}
              </div>

              {item.status === 'uploading' && (
                <button onClick={() => onPause(item.id)} className={iconButton} aria-label={`Pause ${item.name}`} title="Pause">
                  <Pause width={18} height={18} strokeWidth={1.8} />
                </button>
              )}
              {item.status === 'paused' && (
                <button onClick={() => onResume(item.id)} className={iconButton} aria-label={`Resume ${item.name}`} title="Resume">
                  <Play width={18} height={18} strokeWidth={1.8} />
                </button>
              )}
            </li>
          )
        })}
      </ul>
    </div>
  )
}
