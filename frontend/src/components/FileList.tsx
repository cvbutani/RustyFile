import { useMemo } from 'react'
import type { useFiles } from '../hooks/useFiles'
import type { FileEntry } from '../lib/types'
import FileRow from './FileRow'
import Loading from './Loading'
import { ledgerLabel } from '../lib/ui'

interface FileListProps {
  files: ReturnType<typeof useFiles>
  onItemClick: (entry: FileEntry) => void
  onDelete: (path: string) => void
  selected: Set<string>
  onToggleSelect: (path: string) => void
  onExtract?: (path: string) => void
}

export default function FileList({
  files,
  onItemClick,
  onDelete,
  selected,
  onToggleSelect,
  onExtract,
}: FileListProps) {
  const { listing, loading, error } = files
  // Sort: directories first, then files, both alphabetically
  const items = listing?.items
  const sorted = useMemo(
    () => [...(items ?? [])].sort((a, b) => {
      if (a.is_dir !== b.is_dir) return a.is_dir ? -1 : 1
      return a.name.localeCompare(b.name)
    }),
    [items]
  )

  if (loading) return <Loading />

  if (error) {
    return (
      <div role="alert" className="flex-1 flex flex-col items-center justify-center gap-2 px-6 text-center">
        <p className="font-display font-semibold text-[30px] leading-tight">Couldn't load this folder</p>
        <p className="text-[15px] text-danger">{error}</p>
      </div>
    )
  }

  if (!listing || listing.items.length === 0) {
    return (
      <div className="flex-1 flex flex-col items-center justify-center gap-2 px-6 text-center">
        <p className="font-display font-semibold text-[30px] leading-tight">This folder is empty</p>
        <p className="text-[15px] text-ink-2">Upload a file or create a folder.</p>
      </div>
    )
  }

  const selectMode = selected.size > 0
  const groups = [
    { label: 'Folders', count: listing.num_dirs, entries: sorted.filter((e) => e.is_dir) },
    { label: 'Files', count: listing.num_files, entries: sorted.filter((e) => !e.is_dir) },
  ]

  return (
    <div className="flex-1 overflow-y-auto pb-24 md:pb-0">
      {/* Desktop column headers */}
      <div className="sticky top-0 z-10 bg-ground hidden md:grid grid-cols-[1fr_110px_150px_168px] items-center h-9 px-6 border-b border-rule">
        <span className={ledgerLabel}>Name</span>
        <span className={ledgerLabel}>Size</span>
        <span className={ledgerLabel}>Modified</span>
        <span />
      </div>

      {groups.map(
        (group) =>
          group.entries.length > 0 && (
            <section key={group.label}>
              <h2 className={`${ledgerLabel} px-4 md:px-6 pt-4 pb-2 border-b border-rule`}>
                {group.label} · {group.count}
              </h2>
              {group.entries.map((entry) => (
                <FileRow
                  key={entry.path}
                  entry={entry}
                  onItemClick={onItemClick}
                  onDelete={onDelete}
                  isSelected={selected.has(entry.path)}
                  selectMode={selectMode}
                  onToggleSelect={onToggleSelect}
                  onExtract={onExtract}
                />
              ))}
            </section>
          ),
      )}
    </div>
  )
}
