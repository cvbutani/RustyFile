import { useEffect, useState } from 'react'
import { NavLink } from 'react-router'
import { Activity, Clock, Folder, Link as LinkIcon, Settings, Star, Trash } from 'iconoir-react'
import { api } from '../api/client'
import type { DirListing } from '../lib/types'
import Brand from './Brand'
import StorageMeter from './StorageMeter'
import { ledgerLabel } from '../lib/ui'

const linkClass = ({ isActive }: { isActive: boolean }) =>
  `flex items-center gap-3 h-11 px-3 rounded-full text-[15px] font-medium transition ${
    isActive ? 'bg-accent-tint text-accent' : 'text-ink-2 hover:bg-raised hover:text-ink'
  }`

export default function Sidebar() {
  const [dirs, setDirs] = useState<{ name: string; path: string }[]>([])
  const [loadError, setLoadError] = useState<string | null>(null)

  useEffect(() => {
    const controller = new AbortController()
    api
      .get<DirListing>('/api/fs', controller.signal)
      .then((listing) => {
        setDirs(
          listing.items
            .filter((i) => i.is_dir)
            .map((i) => ({ name: i.name, path: i.path })),
        )
      })
      .catch((err) => {
        if (err instanceof DOMException && err.name === 'AbortError') return
        setLoadError(err instanceof Error ? err.message : 'Failed to load directories')
      })
    return () => controller.abort()
  }, [])

  return (
    <div className="flex flex-col h-full">
      {/* Header */}
      <div className="h-16 flex items-center px-5 border-b border-rule shrink-0">
        <Brand />
      </div>

      {/* Navigation */}
      <nav className="flex-1 py-3 px-3 space-y-0.5 overflow-y-auto">
        {loadError && (
          <div role="alert" className="px-3 py-2 text-[13px] text-danger">
            {loadError}
          </div>
        )}
        <NavLink to="/browse" end className={linkClass}>
          <Folder width={20} height={20} strokeWidth={1.8} />
          Files
        </NavLink>
        <NavLink to="/favorites" className={linkClass}>
          <Star width={20} height={20} strokeWidth={1.8} />
          Favorites
        </NavLink>
        <NavLink to="/recent" className={linkClass}>
          <Clock width={20} height={20} strokeWidth={1.8} />
          Recent
        </NavLink>
        <NavLink to="/shares" className={linkClass}>
          <LinkIcon width={20} height={20} strokeWidth={1.8} />
          Shared links
        </NavLink>
        <NavLink to="/activity" className={linkClass}>
          <Activity width={20} height={20} strokeWidth={1.8} />
          Activity
        </NavLink>
        <NavLink to="/trash" className={linkClass}>
          <Trash width={20} height={20} strokeWidth={1.8} />
          Trash
        </NavLink>
        <NavLink to="/settings" className={linkClass}>
          <Settings width={20} height={20} strokeWidth={1.8} />
          Settings
        </NavLink>

        {dirs.length > 0 && <div className={`${ledgerLabel} px-3 pt-5 pb-2`}>Folders · {dirs.length}</div>}
        {dirs.map((d) => (
          <NavLink key={d.path} to={`/browse/${d.path}`} className={linkClass}>
            <Folder width={20} height={20} strokeWidth={1.8} className="shrink-0" />
            <span className="truncate">{d.name}</span>
          </NavLink>
        ))}
      </nav>

      <StorageMeter />
    </div>
  )
}
