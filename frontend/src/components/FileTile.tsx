import { memo } from 'react'
import { Trash, Download, Expand } from 'iconoir-react'
import type { FileEntry } from '../lib/types'
import { formatSize, formatDate } from '../lib/format'
import { isExtractableArchive } from '../lib/archive'
import { downloadHref } from '../lib/rowActions'
import { iconButton, meta } from '../lib/ui'
import TypeTile from './TypeTile'
import TagDots from './tags/TagDots'
import FileActionMenu from './actions/FileActionMenu'

interface FileTileProps {
  entry: FileEntry
  onItemClick: (entry: FileEntry) => void
  onDelete: (path: string) => void
  isSelected: boolean
  selectMode: boolean
  onToggleSelect: (path: string) => void
  onExtract?: (path: string) => void
}

/** Grid view counterpart of FileRow. */
export default memo(function FileTile({
  entry,
  onItemClick,
  onDelete,
  isSelected,
  selectMode,
  onToggleSelect,
  onExtract,
}: FileTileProps) {
  const handleClick = () => {
    if (selectMode) {
      onToggleSelect(entry.path)
    } else {
      onItemClick(entry)
    }
  }

  return (
    <li
      className={`group relative flex flex-col min-w-0 rounded-[10px] border cursor-pointer transition ${
        isSelected ? 'bg-accent-tint border-accent' : 'border-rule hover:bg-surface'
      }`}
      onClick={handleClick}
    >
      <div className="p-2 pb-0">
        <TypeTile entry={entry} large />
      </div>

      {/* Always visible on touch screens, which have no hover. */}
      <label
        className={`absolute top-3 left-3 flex items-center justify-center size-7 rounded-md border border-rule bg-surface cursor-pointer transition-opacity group-hover:opacity-100 focus-within:opacity-100 ${
          selectMode ? 'opacity-100' : 'md:opacity-0'
        }`}
        onClick={(e) => e.stopPropagation()}
      >
        <input
          type="checkbox"
          checked={isSelected}
          onChange={() => onToggleSelect(entry.path)}
          aria-label={`Select ${entry.name}`}
          className="size-4 accent-[var(--f-accent)] cursor-pointer"
        />
      </label>

      {/* Its click reaches the tile's handler; being a button makes it reachable by keyboard. */}
      <button type="button" className="block w-full min-w-0 px-2.5 pt-2 text-left" title={entry.name}>
        <span className="flex items-center gap-2">
          <span className="truncate text-[15px] font-medium text-ink">{entry.name}</span>
          <TagDots path={entry.path} />
        </span>
        <span className={`${meta} block truncate`}>
          {entry.is_dir ? 'Folder' : formatSize(entry.size)} · {formatDate(entry.modified)}
        </span>
      </button>

      <div
        className={`flex flex-wrap items-center justify-end ${selectMode ? 'invisible' : ''}`}
        onClick={(e) => e.stopPropagation()}
      >
        {onExtract && isExtractableArchive(entry) && (
          <button
            type="button"
            onClick={() => onExtract(entry.path)}
            className={iconButton}
            title="Extract here"
            aria-label={`Extract ${entry.name}`}
          >
            <Expand width={18} height={18} strokeWidth={1.8} />
          </button>
        )}
        <a
          href={downloadHref(entry)}
          className={iconButton}
          title={entry.is_dir ? 'Download as ZIP' : 'Download'}
          aria-label={entry.is_dir ? `Download ${entry.name} as ZIP` : `Download ${entry.name}`}
        >
          <Download width={18} height={18} strokeWidth={1.8} />
        </a>
        <button
          type="button"
          onClick={() => onDelete(entry.path)}
          className={`${iconButton} hover:!text-danger`}
          title="Delete"
          aria-label={`Delete ${entry.name}`}
        >
          <Trash width={18} height={18} strokeWidth={1.8} />
        </button>
        <FileActionMenu entry={entry} />
      </div>
    </li>
  )
})
