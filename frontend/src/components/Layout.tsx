import { Link, Outlet } from 'react-router'
import Sidebar from './Sidebar'
import BottomNav from './BottomNav'
import Brand from './Brand'
import { Clock, Settings, Star } from 'iconoir-react'
import { iconButton } from '../lib/ui'

export default function Layout() {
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
            <Link to="/settings" className={iconButton} aria-label="Settings">
              <Settings width={22} height={22} strokeWidth={1.8} />
            </Link>
          </div>
        </header>

        {/* Routed content */}
        <Outlet />
      </main>

      {/* Mobile bottom nav */}
      <BottomNav />
    </div>
  )
}
