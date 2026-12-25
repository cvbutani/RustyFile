export default function Loading({ label = 'Loading', fill = true }: { label?: string; fill?: boolean }) {
  return (
    <div
      role="status"
      className={`flex items-center justify-center gap-3 text-[15px] text-ink-2 ${fill ? 'flex-1 h-full min-h-40' : 'py-12'}`}
    >
      <span className="size-4 rounded-full border-2 border-rule-strong border-t-accent animate-spin" />
      {label}…
    </div>
  )
}
