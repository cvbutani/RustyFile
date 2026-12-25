import FileRow from '../FileRow'
import FileList from '../FileList'
import SearchSnippet from '../SearchSnippet'
import Loading from '../Loading'
import type { useFiles } from '../../hooks/useFiles'
import type { FileEntry } from '../../lib/types'
import { ledgerLabel } from '../../lib/ui'
import type { BrowserSearch } from './useBrowserSearch'

interface BrowserListingProps {
  search: BrowserSearch
  files: ReturnType<typeof useFiles>
  onItemClick: (entry: FileEntry) => void
  onDelete: (path: string) => void
  selected: Set<string>
  onToggleSelect: (path: string) => void
  onExtract: (path: string) => void
  tagFilter: number | null
  onTagFilterChange: (tagId: number | null) => void
}

/** Search results while a search is active, otherwise the folder listing. */
export default function BrowserListing({
  search,
  files,
  onItemClick,
  onDelete,
  selected,
  onToggleSelect,
  onExtract,
  tagFilter,
  onTagFilterChange,
}: BrowserListingProps) {
  if (!search.isActive) {
    return (
      <FileList
        files={files}
        onItemClick={onItemClick}
        onDelete={onDelete}
        selected={selected}
        onToggleSelect={onToggleSelect}
        onExtract={onExtract}
        tagFilter={tagFilter}
        onTagFilterChange={onTagFilterChange}
      />
    )
  }

  return (
    <div className="flex-1 overflow-y-auto pb-36 md:pb-0">
      {search.loading ? (
        <Loading label="Searching" fill={false} />
      ) : search.error ? (
        <p role="alert" className="py-12 text-center text-[15px] text-danger">{search.error}</p>
      ) : search.results.length === 0 && search.query.length >= 2 ? (
        <p className="py-12 px-6 text-center font-display font-semibold text-[30px] leading-tight">
          No matches for “{search.query}”
        </p>
      ) : search.results.length > 0 ? (
        <>
          <h2 className={`${ledgerLabel} px-4 md:px-6 py-3 border-b border-rule`}>
            Results · {search.results.length} of {search.total}
          </h2>
          {search.results.map((entry) => (
            <div key={entry.path}>
              <FileRow
                entry={entry}
                onItemClick={onItemClick}
                onDelete={onDelete}
                isSelected={false}
                selectMode={false}
                onToggleSelect={() => {}}
                showFullPath
                selectable={false}
              />
              {entry.snippet && <SearchSnippet snippet={entry.snippet} />}
            </div>
          ))}
        </>
      ) : null}
    </div>
  )
}
