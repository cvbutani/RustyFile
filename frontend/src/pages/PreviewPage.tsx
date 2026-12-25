import { useLocation, useNavigate } from 'react-router'
import { NavArrowLeft, NavArrowRight, Download } from 'iconoir-react'
import { encodeFsPath, extractFsPath } from '../lib/paths'
import Breadcrumbs from '../components/Breadcrumbs'
import { iconButton, secondaryButton } from '../lib/ui'

export default function PreviewPage() {
  const location = useLocation()
  const navigate = useNavigate()

  const filePath = extractFsPath(location.pathname, '/preview/')
  const filename = filePath.split('/').pop() ?? ''

  const parentSegments = filePath.split('/')
  parentSegments.pop()
  const parentPath = parentSegments.join('/')

  const imageUrl = `/api/fs/download/${encodeFsPath(filePath)}?inline=true`

  return (
    <div className="matte flex-1 flex flex-col h-full overflow-hidden">
      {/* Header with navigation */}
      <header className="h-16 border-b border-rule flex items-center px-3 md:px-6 shrink-0 gap-3">
        <div className="hidden sm:flex items-center shrink-0">
          <button
            onClick={() => navigate(-1)}
            className={iconButton}
            title="Back"
          >
            <NavArrowLeft width={20} height={20} strokeWidth={1.8} />
          </button>
          <button
            onClick={() => navigate(1)}
            className={iconButton}
            title="Forward"
          >
            <NavArrowRight width={20} height={20} strokeWidth={1.8} />
          </button>
        </div>
        <Breadcrumbs
          path={filePath}
          onNavigate={(p) => navigate(`/browse/${encodeFsPath(p)}`)}
        />
        <div className="ml-auto flex items-center gap-2 shrink-0">
          <a
            href={`/api/fs/download/${encodeFsPath(filePath)}`}
            className={iconButton}
            title="Download"
          >
            <Download width={20} height={20} strokeWidth={1.8} />
          </a>
          <button
            onClick={() => navigate(`/browse/${encodeFsPath(parentPath)}`)}
            className={secondaryButton}
          >
            Close
          </button>
        </div>
      </header>

      {/* Image display */}
      <div className="flex-1 flex items-center justify-center p-4 overflow-hidden">
        <img
          src={imageUrl}
          alt={filename}
          className="max-w-full max-h-full object-contain"
        />
      </div>

      {/* Footer with filename */}
      <footer className="h-9 bg-surface border-t border-rule flex items-center px-4 shrink-0">
        <span className="font-mono text-[12px] text-ink-2 truncate">
          {filename}
        </span>
      </footer>
    </div>
  )
}
