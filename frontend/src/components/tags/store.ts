import { useEffect, useMemo, useSyncExternalStore } from 'react'
import { api } from '../../api/client'
import { useAuth } from '../../hooks/auth-context'
import { tagsByPath, type Tag, type TaggedItem } from '../../lib/tags'

interface Snapshot {
  /** The session the data belongs to. */
  owner: unknown
  tags: Tag[]
  items: TaggedItem[]
  error: string | null
}

const EMPTY: Snapshot = { owner: null, tags: [], items: [], error: null }
let snapshot = EMPTY
const listeners = new Set<() => void>()
/** Only the latest fetch may publish its result. */
let version = 0

const publish = (next: Snapshot) => {
  snapshot = next
  listeners.forEach((listener) => listener())
}

const subscribe = (listener: () => void) => {
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
  }
}

export async function reloadTags() {
  const mine = ++version
  const { owner } = snapshot
  try {
    const [{ tags }, { items }] = await Promise.all([
      api.get<{ tags: Tag[] }>('/api/tags'),
      api.get<{ items: TaggedItem[] }>('/api/tags/assignments'),
    ])
    if (mine === version) publish({ owner, tags, items, error: null })
  } catch (err) {
    if (mine !== version) return
    publish({ ...snapshot, error: err instanceof Error ? err.message : 'Failed to load tags' })
  }
}

/** The tags, and which paths carry them, as the signed-in user sees them. */
export function useTags() {
  // A new `user` object means a new sign-in, so it identifies the session.
  const { user } = useAuth()
  const current = useSyncExternalStore(subscribe, () => snapshot)
  useEffect(() => {
    if (snapshot.owner === user) return
    publish({ ...EMPTY, owner: user })
    void reloadTags()
  }, [user])
  const { tags, items, error } = current.owner === user ? current : EMPTY
  const byPath = useMemo(() => tagsByPath(tags, items), [tags, items])
  return { tags, byPath, error }
}
