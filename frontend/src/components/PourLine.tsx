export type PourState = 'uploading' | 'paused' | 'failed' | 'complete' | 'queued'

const FILL: Record<PourState, string> = {
  uploading: 'bg-accent pour-heat',
  paused: 'bg-warning',
  failed: 'bg-danger',
  complete: 'bg-ok',
  queued: 'bg-accent',
}

/** Upload progress as a rust level in a ticked track. */
export default function PourLine({ progress, state }: { progress: number; state: PourState }) {
  return (
    <div
      role="progressbar"
      aria-valuenow={progress}
      aria-valuemin={0}
      aria-valuemax={100}
      className="relative h-1.5 rounded-[2px] bg-sunken"
    >
      <div
        className={`absolute inset-y-px left-0 rounded-[2px] transition-[width] duration-[450ms] ease-linear ${FILL[state]}`}
        style={{ width: `${progress}%` }}
      />
      {[25, 50, 75].map((tick) => (
        <span key={tick} className="absolute -inset-y-0.5 w-px bg-rule-strong" style={{ left: `${tick}%` }} />
      ))}
      {state === 'uploading' && (
        <span
          className="absolute -inset-y-[3px] w-0.5 -translate-x-full bg-[#FFF1E8] ring-1 ring-accent transition-[left] duration-[450ms] ease-linear"
          style={{ left: `${progress}%` }}
        />
      )}
    </div>
  )
}
