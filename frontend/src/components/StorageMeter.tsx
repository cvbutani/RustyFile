import { HardDrive } from 'iconoir-react'
import { ledgerLabel, meta } from '../lib/ui'

export default function StorageMeter() {
  return (
    /* TODO: wire to /api/system/info when available */
    <div className="px-5 py-4 border-t border-rule">
      <div className="flex items-center justify-between mb-2">
        <div className="flex items-center gap-2 text-ink-2">
          <HardDrive width={14} height={14} strokeWidth={1.8} />
          <span className={ledgerLabel}>Storage</span>
        </div>
        <span className={meta}>--%</span>
      </div>
      <div className="h-1.5 w-full rounded-[2px] bg-sunken">
        <div className="h-full rounded-[2px] bg-accent" style={{ width: '0%' }} />
      </div>
      <p className={`${meta} mt-1.5`}>-- / --</p>
    </div>
  )
}
