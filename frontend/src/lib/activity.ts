// Kept free of React so `node --test` can load it.

export interface ActivityEntry {
  id: number
  ts: number
  username: string
  action: string
  /** Null when there is none or the reader may not see it. */
  path: string | null
  dest_path: string | null
  client: string
}

export interface ActivityPage {
  entries: ActivityEntry[]
  next_before: number | null
}

const VERBS: Record<string, string> = {
  sign_in: 'signed in',
  upload: 'uploaded',
  create_folder: 'created the folder',
  edit: 'edited',
  download: 'downloaded',
  copy: 'copied',
  move: 'moved',
  trash: 'moved to trash',
  delete: 'permanently deleted',
  restore: 'restored',
  purge: 'removed from trash',
  restore_version: 'restored an older version of',
  extract: 'extracted',
  create_user: 'created the user',
  update_user: 'changed the user',
  delete_user: 'deleted the user',
  create_tag: 'created a tag',
  update_tag: 'changed a tag',
  delete_tag: 'deleted a tag',
  tag: 'tagged',
  untag: 'removed a tag from',
  comment: 'commented on',
  edit_comment: 'edited a comment on',
  delete_comment: 'deleted a comment on',
  share: 'created a share link to',
  unshare: 'revoked a share link to',
}

const CLIENTS: Record<string, string> = {
  web: 'Web',
  api_token: 'App',
  webdav: 'WebDAV',
  signed_url: 'Link',
  share_link: 'Share link',
}

/** What happened, as the end of the sentence "<user> …". */
export function describeActivity(entry: ActivityEntry): string {
  const verb = VERBS[entry.action] ?? entry.action
  // These name no file.
  if (['sign_in', 'create_tag', 'update_tag', 'delete_tag'].includes(entry.action)) return verb
  const source = entry.path ?? 'something private'
  if (entry.action === 'copy' || entry.action === 'move' || entry.action === 'extract') {
    return `${verb} ${source} to ${entry.dest_path ?? 'a private folder'}`
  }
  return `${verb} ${source}`
}

export function clientLabel(client: string): string {
  return CLIENTS[client] ?? client
}
