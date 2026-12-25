// Kept free of React so `node --test` can load it.

export interface Tag {
  id: number
  name: string
  /** `#rrggbb`. */
  color: string
  can_edit: boolean
}

export interface TaggedItem {
  path: string
  is_dir: boolean
  tag_ids: number[]
}

export interface Comment {
  id: number
  username: string
  body: string
  /** Unix seconds. */
  created_at: number
  updated_at: number | null
  can_edit: boolean
  can_delete: boolean
}

/** The colors offered for a new tag. */
export const TAG_COLORS = [
  '#d9480f',
  '#e8a317',
  '#2b8a3e',
  '#0c8599',
  '#1c7ed6',
  '#7048e8',
  '#c2255c',
  '#868e96',
] as const

/** The tags of every tagged path, in the order of the tag list. */
export function tagsByPath(tags: Tag[], items: TaggedItem[]): Map<string, Tag[]> {
  return new Map(
    items.map((item) => [item.path, tags.filter((tag) => item.tag_ids.includes(tag.id))]),
  )
}

/** The entries carrying `tagId`; all of them when there is no filter. */
export function withTag<T extends { path: string }>(
  entries: T[],
  byPath: Map<string, Tag[]>,
  tagId: number | null,
): T[] {
  if (tagId === null) return entries
  return entries.filter((entry) => byPath.get(entry.path)?.some((tag) => tag.id === tagId))
}
