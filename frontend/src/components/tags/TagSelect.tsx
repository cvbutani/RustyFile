import { useTags } from './store'

interface TagSelectProps {
  value: number | null
  onChange: (tagId: number | null) => void
  className: string
}

/** "Show only items with this tag". Renders nothing while there are no tags. */
export default function TagSelect({ value, onChange, className }: TagSelectProps) {
  const { tags } = useTags()
  if (tags.length === 0 && value === null) return null
  return (
    <select
      value={value ?? ''}
      onChange={(e) => onChange(e.target.value ? Number(e.target.value) : null)}
      aria-label="Tag filter"
      className={className}
    >
      <option value="">Any tag</option>
      {tags.map((tag) => (
        <option key={tag.id} value={tag.id}>
          {tag.name}
        </option>
      ))}
    </select>
  )
}
