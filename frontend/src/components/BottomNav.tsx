import { NavLink, useLocation } from 'react-router'
import { Folder, EditPencil, MediaVideo, Settings } from 'iconoir-react'

const TABS = [
  { to: '/browse', label: 'Files', icon: Folder, needsFile: false },
  { to: '/edit', label: 'Editor', icon: EditPencil, needsFile: true },
  { to: '/play', label: 'Media', icon: MediaVideo, needsFile: true },
  { to: '/settings', label: 'Settings', icon: Settings, needsFile: false },
] as const

export default function BottomNav() {
  const location = useLocation()

  return (
    <nav className="md:hidden fixed bottom-0 left-0 right-0 h-16 bg-surface border-t border-rule flex items-stretch z-50">
      {TABS.map(({ to, label, icon: Icon, needsFile }) => {
        // For file-dependent tabs, check if a file is currently open
        const hasFile = needsFile && location.pathname.startsWith(to + '/')
        const isDisabled = needsFile && !hasFile && !location.pathname.startsWith(to)
        const dest = isDisabled ? '/browse' : to

        return (
          <NavLink
            key={to}
            to={dest}
            className={({ isActive }) =>
              `flex-1 flex flex-col items-center justify-center gap-1 ${
                isActive && !isDisabled ? 'text-accent' : isDisabled ? 'text-ink-3 opacity-50' : 'text-ink-2'
              }`
            }
          >
            {({ isActive }) => (
              <>
                <span
                  className={`flex items-center justify-center w-14 h-7 rounded-full transition ${
                    isActive && !isDisabled ? 'bg-accent-tint' : ''
                  }`}
                >
                  <Icon width={20} height={20} strokeWidth={1.8} />
                </span>
                <span className="text-[12px] font-semibold">{label}</span>
              </>
            )}
          </NavLink>
        )
      })}
    </nav>
  )
}
