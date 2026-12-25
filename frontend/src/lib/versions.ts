/** Shapes and URLs of the version history API (`src/api/versions.rs`). */

export interface FileVersion {
  id: number
  path: string
  /** Counts up per path; the newest version has the highest number. */
  version: number
  size_bytes: number
  /** Unix seconds at which this content was saved aside, just before being replaced. */
  created_at: number
}

export interface VersionList {
  versions: FileVersion[]
}

/** `path` is root-relative and goes in the query string, so it is encoded as one value. */
export const versionListUrl = (path: string) => `/api/versions?path=${encodeURIComponent(path)}`

export const versionDownloadUrl = (id: number) => `/api/versions/${id}/download`

export const versionRestoreUrl = (id: number) => `/api/versions/${id}/restore`
