interface BreadcrumbsProps {
  path: string
  onNavigate: (path: string) => void
}

export default function Breadcrumbs({ path, onNavigate }: BreadcrumbsProps) {
  const segments = path ? path.split('/').filter(Boolean) : []
  const crumb = (current: boolean) =>
    `h-11 px-1 transition hover:text-accent ${current ? 'text-accent font-medium' : 'text-ink-2'}`

  return (
    <div className="flex items-center font-mono text-[13px] min-w-0">
      <button
        onClick={() => onNavigate('')}
        aria-label="Root folder"
        className={`shrink-0 min-w-6 ${crumb(segments.length === 0)}`}
      >
        ~
      </button>

      {segments.map((segment, i) => {
        const segmentPath = segments.slice(0, i + 1).join('/')
        const isLast = i === segments.length - 1

        return (
          <span key={segmentPath} className="flex items-center min-w-0">
            <span className="text-ink-3 mx-0.5 shrink-0">/</span>
            <button
              onClick={() => onNavigate(segmentPath)}
              aria-current={isLast ? 'page' : undefined}
              className={`truncate ${crumb(isLast)}`}
            >
              {segment}
            </button>
          </span>
        )
      })}
    </div>
  )
}
