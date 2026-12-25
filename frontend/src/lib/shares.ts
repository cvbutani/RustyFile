// Kept free of React so `node --test` can load it.

export interface Share {
  id: number
  /** Null when the reader can no longer see what the link points to. */
  path: string | null
  is_dir: boolean
  has_password: boolean
  expires_at: number | null
  max_downloads: number | null
  download_count: number
  created_at: number
  created_by: string
  active: boolean
}

export interface NewShare {
  path: string
  password?: string
  expires_in_hours?: number
  max_downloads?: number
}

export interface CreatedShare extends Share {
  token: string
}

/** What the public page is told about a link. */
export interface PublicShare {
  password_required: boolean
  name: string | null
  is_dir: boolean | null
  size: number | null
  expires_at: number | null
  downloads_left: number | null
}

export interface PublicItem {
  name: string
  is_dir: boolean
  size: number
  modified: number
}

export const EXPIRY_CHOICES: { label: string; hours: number | null }[] = [
  { label: 'Never', hours: null },
  { label: '1 hour', hours: 1 },
  { label: '1 day', hours: 24 },
  { label: '7 days', hours: 24 * 7 },
  { label: '30 days', hours: 24 * 30 },
]

export function shareLink(origin: string, token: string): string {
  return `${origin}/s/${token}`
}

export function publicShareUrl(
  token: string,
  route: '' | 'unlock' | 'files' | 'download',
  query: { grant?: string | null; path?: string; inline?: boolean } = {},
): string {
  const params = new URLSearchParams()
  if (query.grant) params.set('grant', query.grant)
  if (query.path) params.set('path', query.path)
  if (query.inline) params.set('inline', 'true')
  const qs = params.toString()
  const base = `/api/public/shares/${encodeURIComponent(token)}`
  return `${base}${route ? `/${route}` : ''}${qs ? `?${qs}` : ''}`
}

/**
 * The download limit as typed: null for none, undefined when it is not a
 * whole number of at least one.
 */
export function parseLimit(text: string): number | null | undefined {
  if (!text.trim()) return null
  const limit = Number(text)
  return Number.isInteger(limit) && limit >= 1 && limit <= 1_000_000 ? limit : undefined
}

export type PreviewKind = 'image' | 'video' | 'audio' | 'document'

/** How the public page can show a file without saving it. */
export function previewKind(name: string): PreviewKind | null {
  const ext = name.slice(name.lastIndexOf('.') + 1).toLowerCase()
  if (['jpg', 'jpeg', 'png', 'gif', 'webp', 'avif', 'bmp'].includes(ext)) return 'image'
  if (['mp4', 'webm', 'mov', 'm4v'].includes(ext)) return 'video'
  if (['mp3', 'm4a', 'ogg', 'wav', 'flac', 'aac', 'opus'].includes(ext)) return 'audio'
  if (ext === 'pdf' || ext === 'txt') return 'document'
  return null
}

/** Why a link does not open, for the list of links. */
export function shareState(share: Share, now: number): string {
  if (share.active) return 'Active'
  if (share.expires_at !== null && share.expires_at <= now) return 'Expired'
  if (share.max_downloads !== null && share.download_count >= share.max_downloads) return 'Used up'
  return 'Not available'
}
