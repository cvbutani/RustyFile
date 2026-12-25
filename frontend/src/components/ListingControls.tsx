import { List, ViewGrid, SortDown, SortUp } from 'iconoir-react'
import { SORT_FIELDS, type SortField, type SortState, type ViewMode } from '../lib/listing'
import { iconButton, ledgerLabel } from '../lib/ui'
import TagSelect from './tags/TagSelect'

const SORT_LABELS: Record<SortField, string> = {
  name: 'Name',
  size: 'Size',
  modified: 'Modified',
  type: 'Type',
}

const VIEWS = [
  { mode: 'list', label: 'List view', icon: List },
  { mode: 'grid', label: 'Grid view', icon: ViewGrid },
] as const

interface ListingControlsProps {
  sort: SortState
  onSortChange: (sort: SortState) => void
  view: ViewMode
  onViewChange: (view: ViewMode) => void
  tagFilter: number | null
  onTagFilterChange: (tagId: number | null) => void
}

export default function ListingControls({
  sort,
  onSortChange,
  view,
  onViewChange,
  tagFilter,
  onTagFilterChange,
}: ListingControlsProps) {
  const ascending = sort.order === 'asc'
  const OrderIcon = ascending ? SortUp : SortDown
  const orderLabel = ascending ? 'Ascending, switch to descending' : 'Descending, switch to ascending'

  return (
    <div className="flex items-center gap-1 px-4 md:px-6 py-1 border-b border-rule">
      <label className="flex items-center gap-2 min-w-0">
        <span className={ledgerLabel}>Sort</span>
        <select
          value={sort.field}
          onChange={(e) => onSortChange({ ...sort, field: e.target.value as SortField })}
          className="h-10 px-2 rounded-[10px] bg-surface border border-rule text-ink text-[14px] focus:outline-none focus:border-accent focus:ring-[3px] focus:ring-accent-tint"
        >
          {SORT_FIELDS.map((field) => (
            <option key={field} value={field}>
              {SORT_LABELS[field]}
            </option>
          ))}
        </select>
      </label>
      <button
        type="button"
        onClick={() => onSortChange({ ...sort, order: ascending ? 'desc' : 'asc' })}
        className={iconButton}
        title={orderLabel}
        aria-label={orderLabel}
      >
        <OrderIcon width={18} height={18} strokeWidth={1.8} />
      </button>
      <TagSelect
        value={tagFilter}
        onChange={onTagFilterChange}
        className="h-10 min-w-0 px-2 rounded-[10px] bg-surface border border-rule text-ink text-[14px] focus:outline-none focus:border-accent focus:ring-[3px] focus:ring-accent-tint"
      />
      <div role="group" aria-label="View" className="ml-auto flex">
        {VIEWS.map(({ mode, label, icon: Icon }) => (
          <button
            key={mode}
            type="button"
            onClick={() => onViewChange(mode)}
            className={`${iconButton} ${view === mode ? 'bg-accent-tint !text-accent' : ''}`}
            title={label}
            aria-label={label}
            aria-pressed={view === mode}
          >
            <Icon width={18} height={18} strokeWidth={1.8} />
          </button>
        ))}
      </div>
    </div>
  )
}
