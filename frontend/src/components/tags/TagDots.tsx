import type { Tag } from '../../lib/tags'
import { useTags } from './store'

export function TagDot({ tag }: { tag: Tag }) {
  return <span className="inline-block size-2.5 shrink-0 rounded-full" style={{ background: tag.color }} />
}

/** A colored dot for each tag on `path`. */
export default function TagDots({ path }: { path: string }) {
  const tags = useTags().byPath.get(path)
  if (!tags?.length) return null
  const names = tags.map((tag) => tag.name).join(', ')
  return (
    <span role="img" aria-label={`Tags: ${names}`} title={names} className="inline-flex shrink-0 gap-1">
      {tags.map((tag) => (
        <TagDot key={tag.id} tag={tag} />
      ))}
    </span>
  )
}
