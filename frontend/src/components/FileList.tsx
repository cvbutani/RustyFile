import { useEffect, useRef, useState } from 'react'
import type { useFiles } from '../hooks/useFiles'
import type { FileEntry } from '../lib/types'
import { parseView, type SortState, type ViewMode } from '../lib/listing'
import { readPreference, writePreference } from '../lib/preferences'
import FileRow from './FileRow'
import FileTile from './FileTile'
import ListingControls from './ListingControls'
import Loading from './Loading'
import { reloadTags, useTags } from './tags/store'
import { withTag } from '../lib/tags'
import { ledgerLabel, secondaryButton } from '../lib/ui'

const VIEW_KEY = 'rustyfile.view'

interface FileListProps {
  files: ReturnType<typeof useFiles>
  onItemClick: (entry: FileEntry) => void
  onDelete: (path: string) => void
  selected: Set<string>
  onToggleSelect: (path: string) => void
  onExtract?: (path: string) => void
  tagFilter: number | null
  onTagFilterChange: (tagId: number | null) => void
}

export default function FileList({
  files,
  onItemClick,
  onDelete,
  selected,
  onToggleSelect,
  onExtract,
  tagFilter,
  onTagFilterChange,
}: FileListProps) {
  const { listing, loading, error, sort, setSort, loadMore, loadingMore, moreError, loadAll } = files
  const { byPath } = useTags()
  const [view, setViewState] = useState<ViewMode>(() => parseView(readPreference(VIEW_KEY)))
  const scrollRef = useRef<HTMLDivElement>(null)
  const sentinelRef = useRef<HTMLDivElement>(null)

  const setView = (next: ViewMode) => {
    setViewState(next)
    writePreference(VIEW_KEY, next)
  }

  const changeSort = (next: SortState) => {
    scrollRef.current?.scrollTo({ top: 0 })
    // The new order can put selected entries outside the loaded pages, where a
    // bulk delete would remove them unseen.
    selected.forEach(onToggleSelect)
    setSort(next)
  }

  // Tagged items follow renames and other people's changes.
  useEffect(() => {
    if (listing) void reloadTags()
  }, [listing])

  // A filter covers the whole folder, not only the pages loaded so far.
  const partial = tagFilter !== null && Boolean(listing?.next_cursor)
  useEffect(() => {
    if (partial) loadAll().catch(() => {})
  }, [partial, loadAll])

  const changeTagFilter = (next: number | null) => {
    // As with sorting, nothing may stay selected out of sight.
    selected.forEach(onToggleSelect)
    onTagFilterChange(next)
  }

  // Load the next page as its end comes near. After a failure only the button
  // retries, so that a broken request is not repeated in a loop.
  const cursor = listing?.next_cursor
  useEffect(() => {
    const sentinel = sentinelRef.current
    if (!sentinel || !cursor || loading || moreError) return
    const observer = new IntersectionObserver(
      (hits) => {
        if (hits.some((hit) => hit.isIntersecting)) void loadMore()
      },
      { root: scrollRef.current, rootMargin: '0px 0px 400px 0px' },
    )
    observer.observe(sentinel)
    return () => observer.disconnect()
  }, [cursor, loading, moreError, loadMore])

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
  // The server sorts, folders first, so the order of `items` is kept.
  const shown = withTag(listing.items, byPath, tagFilter)
  const folders = shown.filter((e) => e.is_dir)
  const documents = shown.filter((e) => !e.is_dir)
  const groups = [
    { label: 'Folders', count: tagFilter === null ? listing.num_dirs : folders.length, entries: folders },
    { label: 'Files', count: tagFilter === null ? listing.num_files : documents.length, entries: documents },
  ]
  const Item = view === 'grid' ? FileTile : FileRow
  const items = (entries: FileEntry[]) =>
    entries.map((entry) => (
      <Item
        key={entry.path}
        entry={entry}
        onItemClick={onItemClick}
        onDelete={onDelete}
        isSelected={selected.has(entry.path)}
        selectMode={selectMode}
        onToggleSelect={onToggleSelect}
        onExtract={onExtract}
      />
    ))

  return (
    <div className="flex-1 flex flex-col min-h-0">
      <ListingControls
        sort={sort}
        onSortChange={changeSort}
        view={view}
        onViewChange={setView}
        tagFilter={tagFilter}
        onTagFilterChange={changeTagFilter}
      />

      <div ref={scrollRef} className="flex-1 overflow-y-auto pb-36 md:pb-0">
        {listing.truncated && (
          <p role="status" className="px-4 md:px-6 py-2.5 border-b border-rule bg-surface text-[14px] text-ink-2">
            This folder is too large to list in full. Only {listing.total ?? listing.items.length} items are
            available here, and sorting covers only those.
          </p>
        )}

        {/* Desktop column headers */}
        {view === 'list' && (
          <div className="sticky top-0 z-10 bg-ground hidden md:grid grid-cols-[1fr_110px_150px_168px] items-center h-9 px-6 border-b border-rule">
            <span className={ledgerLabel}>Name</span>
            <span className={ledgerLabel}>Size</span>
            <span className={ledgerLabel}>Modified</span>
            <span />
          </div>
        )}

        {shown.length === 0 && !partial && (
          <p className="py-12 px-6 text-center text-[15px] text-ink-2">Nothing here has this tag.</p>
        )}

        {groups.map(
          (group) =>
            group.entries.length > 0 && (
              <section key={group.label}>
                <h2 className={`${ledgerLabel} px-4 md:px-6 pt-4 pb-2 border-b border-rule`}>
                  {group.label} · {group.count}
                </h2>
                {view === 'grid' ? (
                  <ul className="grid grid-cols-[repeat(auto-fill,minmax(150px,1fr))] gap-3 p-3 md:px-6">
                    {items(group.entries)}
                  </ul>
                ) : (
                  items(group.entries)
                )}
              </section>
            ),
        )}

        {cursor && (
          <div ref={sentinelRef} className="flex flex-col items-center gap-2 px-4 py-4">
            {moreError && (
              <p role="alert" className="text-[14px] text-danger">
                {moreError}
              </p>
            )}
            <button type="button" onClick={() => void loadMore()} disabled={loadingMore} className={secondaryButton}>
              {loadingMore ? 'Loading…' : 'Load more'}
            </button>
          </div>
        )}
      </div>
    </div>
  )
}
