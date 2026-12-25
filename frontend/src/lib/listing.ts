/** Pure helpers for the folder listing: sorting, view choice, paging, thumbnails. */
import { encodeFsPath } from './paths.ts'
import type { DirListing, FileEntry } from './types.ts'

export const SORT_FIELDS = ['name', 'size', 'modified', 'type'] as const

export type SortField = (typeof SORT_FIELDS)[number]

export interface SortState {
  field: SortField
  order: 'asc' | 'desc'
}

export type ViewMode = 'list' | 'grid'

export const DEFAULT_SORT: SortState = { field: 'name', order: 'asc' }

export const PAGE_SIZE = 200

/** A `limit` above any real folder; the server clamps it to `max_listing_items`. */
export const ALL_ITEMS = 1_000_000_000

export function parseSort(raw: string | null): SortState {
  const [field, order, ...rest] = (raw ?? '').split(':')
  const known = SORT_FIELDS.find((f) => f === field)
  if (!known || (order !== 'asc' && order !== 'desc') || rest.length > 0) return DEFAULT_SORT
  return { field: known, order }
}

export function parseView(raw: string | null): ViewMode {
  return raw === 'grid' ? 'grid' : 'list'
}

export function listingQuery(sort: SortState, limit: number, cursor?: string): string {
  const query = new URLSearchParams({ sort: sort.field, order: sort.order, limit: String(limit) })
  if (cursor) query.set('cursor', cursor)
  return query.toString()
}

/** How many entries a re-fetch must ask for so that no loaded page is dropped. */
export function windowLimit(listing: DirListing | null): number {
  if (!listing) return PAGE_SIZE
  const room = listing.next_cursor ? 0 : PAGE_SIZE
  return Math.max(PAGE_SIZE, listing.items.length + room)
}

/**
 * `prev` with the following page `next` added. The cursor is an offset, so a
 * folder that changed in between can repeat an entry; it is kept only once.
 */
export function appendPage(prev: DirListing, next: DirListing): DirListing {
  const seen = new Set(prev.items.map((e) => e.path))
  return { ...next, items: [...prev.items, ...next.items.filter((e) => !seen.has(e.path))] }
}

/** The image formats the server's thumbnailer can decode; it also takes any video. */
const THUMBNAIL_TYPES = new Set(['image/jpeg', 'image/png', 'image/webp'])

/**
 * Thumbnail address, or null for entries without one. Responses are cached as
 * immutable, so the modification time is part of the address.
 */
export function thumbnailUrl(entry: FileEntry, size: 128 | 300): string | null {
  const mime = entry.mime_type ?? ''
  if (entry.is_dir || !(THUMBNAIL_TYPES.has(mime) || mime.startsWith('video/'))) return null
  return `/api/thumbs/${encodeFsPath(entry.path)}?size=${size}&v=${encodeURIComponent(entry.modified)}`
}
