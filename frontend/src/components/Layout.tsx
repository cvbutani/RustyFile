import { Link, Outlet } from 'react-router'
import { useTusUpload } from '../hooks/useTusUpload'
import UploadManager from './UploadManager'
import Sidebar from './Sidebar'
import BottomNav from './BottomNav'
import Brand from './Brand'
import { Activity, Clock, Link as LinkIcon, Settings, Star, Trash } from 'iconoir-react'
import { iconButton } from '../lib/ui'

/** The folder view, if on screen, listens to re-fetch. */
const announceUploads = () => window.dispatchEvent(new Event('rustyfile:uploads-done'))

export default function Layout() {
  // Held here so that uploads, and their questions, outlive page changes.
  const uploads = useTusUpload({ onAllComplete: announceUploads })

  return (
    <div className="flex h-screen overflow-hidden">
      {/* Desktop sidebar */}
      <aside className="hidden md:flex w-[252px] shrink-0 flex-col border-r border-rule bg-surface h-screen">
        <Sidebar />
      </aside>

      {/* Main content */}
      <main className="flex-1 min-w-0 flex flex-col h-screen overflow-hidden pb-16 md:pb-0">
        {/* Mobile header */}
        <header className="md:hidden h-14 flex items-center justify-between px-4 border-b border-rule shrink-0">
          <Brand size={26} />
          <div className="flex items-center">
            <Link to="/favorites" className={iconButton} aria-label="Favorites">
              <Star width={22} height={22} strokeWidth={1.8} />
            </Link>
            <Link to="/recent" className={iconButton} aria-label="Recent">
              <Clock width={22} height={22} strokeWidth={1.8} />
            </Link>
            <Link to="/shares" className={iconButton} aria-label="Shared links">
              <LinkIcon width={22} height={22} strokeWidth={1.8} />
            </Link>
            <Link to="/activity" className={iconButton} aria-label="Activity">
              <Activity width={22} height={22} strokeWidth={1.8} />
            </Link>
            <Link to="/trash" className={iconButton} aria-label="Trash">
              <Trash width={22} height={22} strokeWidth={1.8} />
            </Link>
            <Link to="/settings" className={iconButton} aria-label="Settings">
              <Settings width={22} height={22} strokeWidth={1.8} />
            </Link>
          </div>
        </header>

        <UploadManager
          items={uploads.items}
          preparing={uploads.preparing}
          problem={uploads.problem}
          onPause={uploads.pauseUpload}
          onResume={uploads.resumeUpload}
          onResolve={uploads.resolveConflict}
          onClear={uploads.clearCompleted}
        />

        {/* Routed content */}
        <Outlet context={uploads.addTree} />
      </main>

      {/* Mobile bottom nav */}
      <BottomNav />
    </div>
  )
}
