import { useEffect, useId, useLayoutEffect, useRef, useState, type KeyboardEvent, type RefObject } from 'react'
import { createPortal } from 'react-dom'
import { MoreVert } from 'iconoir-react'
import type { FileEntry } from '../../lib/types'
import { actionLabel, applicableActions, type FileAction } from '../../lib/fileActions'
import { menuPosition } from '../../lib/menuPosition'
import { iconButton } from '../../lib/ui'
import { useFileActions } from './context'

interface FileActionMenuProps {
  entry: FileEntry
  className?: string
  /** Actions of this row only, listed after the registry's. */
  extra?: FileAction[]
}

/** "More actions" button for one entry. Renders nothing when no action applies. */
export default function FileActionMenu({ entry, className = '', extra = [] }: FileActionMenuProps) {
  const { actions, invoke } = useFileActions()
  const [open, setOpen] = useState(false)
  const triggerRef = useRef<HTMLButtonElement>(null)
  const menuId = useId()

  const entries = [entry]
  const available = applicableActions([...actions, ...extra], entries)
  if (available.length === 0) return null

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        onClick={(e) => {
          e.stopPropagation()
          if (!open) available.forEach((a) => a.onMenuOpen?.())
          setOpen(!open)
        }}
        className={`${iconButton} ${className}`}
        title="More actions"
        aria-label={`More actions for ${entry.name}`}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-controls={open ? menuId : undefined}
      >
        <MoreVert width={18} height={18} strokeWidth={1.8} />
      </button>
      {open &&
        createPortal(
          <Menu
            id={menuId}
            label={`Actions for ${entry.name}`}
            entries={entries}
            actions={available}
            triggerRef={triggerRef}
            onClose={() => setOpen(false)}
            onPick={(action) => {
              setOpen(false)
              triggerRef.current?.focus()
              invoke(action, entries)
            }}
          />,
          document.body,
        )}
    </>
  )
}

interface MenuProps {
  id: string
  label: string
  entries: FileEntry[]
  actions: FileAction[]
  triggerRef: RefObject<HTMLButtonElement | null>
  onClose: () => void
  onPick: (action: FileAction) => void
}

/** Portalled to <body> so that the listing's scroll container cannot clip it. */
function Menu({ id, label, entries, actions, triggerRef, onClose, onPick }: MenuProps) {
  const menuRef = useRef<HTMLDivElement>(null)

  useLayoutEffect(() => {
    const menu = menuRef.current
    const trigger = triggerRef.current
    if (!menu || !trigger) return
    const { top, left } = menuPosition(
      trigger.getBoundingClientRect(),
      { width: menu.offsetWidth, height: menu.offsetHeight },
      { width: window.innerWidth, height: window.innerHeight },
    )
    menu.style.top = `${top}px`
    menu.style.left = `${left}px`
    menu.querySelector<HTMLElement>('[role="menuitem"]')?.focus()
  }, [triggerRef])

  useEffect(() => {
    window.addEventListener('resize', onClose)
    return () => window.removeEventListener('resize', onClose)
  }, [onClose])

  const handleKeyDown = (e: KeyboardEvent) => {
    if (e.key === 'Tab') {
      // Focus returns to the trigger first, so Tab carries on from there.
      triggerRef.current?.focus()
      onClose()
      return
    }
    const items = Array.from(menuRef.current?.querySelectorAll<HTMLElement>('[role="menuitem"]') ?? [])
    const current = items.indexOf(document.activeElement as HTMLElement)
    let next: number
    if (e.key === 'ArrowDown') next = (current + 1) % items.length
    else if (e.key === 'ArrowUp') next = (current <= 0 ? items.length : current) - 1
    else if (e.key === 'Home') next = 0
    else if (e.key === 'End') next = items.length - 1
    else if (e.key === 'Escape') {
      e.preventDefault()
      e.stopPropagation()
      triggerRef.current?.focus()
      onClose()
      return
    } else return
    e.preventDefault()
    items[next]?.focus()
  }

  return (
    // Events from a portal still bubble to the row in React's tree.
    <div onClick={(e) => e.stopPropagation()} onKeyDown={handleKeyDown}>
      {/* Takes the outside click, so it does not also open a row. */}
      <div className="fixed inset-0 z-[60]" aria-hidden="true" onClick={onClose} />
      <div
        ref={menuRef}
        id={id}
        role="menu"
        aria-label={label}
        className="fixed z-[60] min-w-48 max-h-[calc(100vh-16px)] overflow-y-auto py-1 rounded-[10px] border border-rule-strong bg-surface shadow-lg"
      >
        {actions.map((action) => (
          <button
            key={action.id}
            type="button"
            role="menuitem"
            tabIndex={-1}
            onClick={() => onPick(action)}
            className={`w-full flex items-center gap-3 h-11 px-4 text-left text-[15px] font-medium hover:bg-raised focus:bg-raised focus:outline-none ${
              action.danger ? 'text-danger' : 'text-ink'
            }`}
          >
            <action.icon width={18} height={18} strokeWidth={1.8} />
            {actionLabel(action, entries)}
          </button>
        ))}
      </div>
    </div>
  )
}
