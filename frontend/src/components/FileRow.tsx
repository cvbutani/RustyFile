import { memo } from 'react'
import { Trash, Download, EditPencil, Expand, CheckCircle } from 'iconoir-react'
import type { FileEntry } from '../lib/types'
import { formatSize, formatDate } from '../lib/format'
import { isTextFile } from '../lib/paths'
import { isExtractableArchive } from '../lib/archive'
import { downloadHref, rowMenuActions } from '../lib/rowActions'
import { iconButton, meta } from '../lib/ui'
import TypeTile from './TypeTile'
import TagDots from './tags/TagDots'
import FileActionMenu from './actions/FileActionMenu'

const MENU_ICONS = { select: CheckCircle, download: Download, delete: Trash }

/** A link click, so that the response's attachment header saves the file. */
function download(href: string) {
  const link = document.createElement('a')
  link.href = href
  link.download = ''
  link.click()
}

interface FileRowProps {
  entry: FileEntry
  onItemClick: (entry: FileEntry) => void
  onDelete: (path: string) => void
  isSelected: boolean
  selectMode: boolean
  onToggleSelect: (path: string) => void
  showFullPath?: boolean
  /** False where the view has no selection. */
  selectable?: boolean
  onExtract?: (path: string) => void
}

export default memo(function FileRow({
  entry,
  onItemClick,
  onDelete,
  isSelected,
  selectMode,
  onToggleSelect,
  showFullPath,
  selectable = true,
  onExtract,
}: FileRowProps) {
  const handleClick = () => {
    if (selectMode) {
      onToggleSelect(entry.path)
    } else {
      onItemClick(entry)
    }
  }

  const name = showFullPath ? entry.path : entry.name
  const checkbox = (
    <input
      type="checkbox"
      checked={isSelected}
      onChange={() => onToggleSelect(entry.path)}
      aria-label={`Select ${entry.name}`}
      className="size-4 accent-[var(--f-accent)] cursor-pointer"
    />
  )

  return (
    <>
      {/* Desktop row */}
      <div
        className={`hidden md:grid grid-cols-[1fr_110px_150px_168px] items-center h-[60px] px-6 border-b border-rule cursor-pointer transition group ${
          isSelected ? 'bg-accent-tint' : 'hover:bg-surface'
        }`}
        onClick={handleClick}
      >
        {/* Name */}
        <div className="flex items-center gap-3 min-w-0">
          {/* Checkbox: visible on hover, keyboard focus or in select mode */}
          <label
            className={`shrink-0 flex items-center justify-center size-5 transition-opacity group-hover:opacity-100 focus-within:opacity-100 ${
              selectMode ? 'opacity-100' : 'opacity-0'
            }`}
            onClick={(e) => e.stopPropagation()}
          >
            {checkbox}
          </label>
          <TypeTile entry={entry} />
          <span className="truncate text-[16px] font-medium text-ink">{name}</span>
          <TagDots path={entry.path} />
        </div>

        {/* Size */}
        <span className={meta}>{entry.is_dir ? '—' : formatSize(entry.size)}</span>

        {/* Modified */}
        <span className={meta} title={entry.modified}>
          {formatDate(entry.modified)}
        </span>

        {/* Quick actions (hover or focus, not in select mode) */}
        <div
          className={`flex items-center justify-end transition-opacity ${
            selectMode
              ? 'invisible'
              : 'opacity-0 group-hover:opacity-100 focus-within:opacity-100 has-aria-expanded:opacity-100'
          }`}
        >
          {!entry.is_dir && isTextFile(entry) && (
            <button
              type="button"
              onClick={(e) => {
                e.stopPropagation()
                onItemClick(entry)
              }}
              className={iconButton}
              title="Edit"
              aria-label={`Edit ${entry.name}`}
            >
              <EditPencil width={18} height={18} strokeWidth={1.8} />
            </button>
          )}
          {onExtract && isExtractableArchive(entry) && (
            <button
              type="button"
              onClick={(e) => {
                e.stopPropagation()
                onExtract(entry.path)
              }}
              className={iconButton}
              title="Extract here"
              aria-label={`Extract ${entry.name}`}
            >
              <Expand width={18} height={18} strokeWidth={1.8} />
            </button>
          )}
          <a
            href={downloadHref(entry)}
            onClick={(e) => e.stopPropagation()}
            className={iconButton}
            title={entry.is_dir ? 'Download as ZIP' : 'Download'}
            aria-label={
              entry.is_dir ? `Download ${entry.name} as ZIP` : `Download ${entry.name}`
            }
          >
            <Download width={18} height={18} strokeWidth={1.8} />
          </a>
          <button
            type="button"
            onClick={(e) => {
              e.stopPropagation()
              onDelete(entry.path)
            }}
            className={`${iconButton} hover:!text-danger`}
            title="Delete"
            aria-label={`Delete ${entry.name}`}
          >
            <Trash width={18} height={18} strokeWidth={1.8} />
          </button>
          <FileActionMenu entry={entry} />
        </div>
      </div>

      {/* Mobile row */}
      <div
        className={`md:hidden flex items-center h-[68px] px-4 gap-3 border-b border-rule cursor-pointer ${
          isSelected ? 'bg-accent-tint' : 'active:bg-surface'
        }`}
        onClick={handleClick}
      >
        {selectMode && (
          <label className="shrink-0" onClick={(e) => e.stopPropagation()}>
            {checkbox}
          </label>
        )}
        <TypeTile entry={entry} />
        <span className="flex-1 min-w-0">
          <span className="flex items-center gap-2">
            <span className="truncate text-[16px] font-medium text-ink">{name}</span>
            <TagDots path={entry.path} />
          </span>
          <span className={`${meta} block truncate`} title={entry.modified}>
            {entry.is_dir ? 'Folder' : formatSize(entry.size)} · {formatDate(entry.modified)}
          </span>
        </span>
        {!selectMode && (
          <FileActionMenu
            entry={entry}
            className="-mr-2"
            extra={rowMenuActions(entry, MENU_ICONS, {
              select: selectable ? onToggleSelect : undefined,
              download,
              delete: onDelete,
            })}
          />
        )}
      </div>
    </>
  )
})
