/** The favorites list as an external store, free of React and of the API client. */

export interface FavoritesClient {
  list: () => Promise<string[]>
  add: (path: string) => Promise<unknown>
  remove: (path: string) => Promise<unknown>
}

export interface FavoritesSnapshot {
  /** The session the list belongs to. */
  owner: unknown
  /** Newest first. Null until the first load succeeds. */
  paths: string[] | null
  error: string | null
}

export function createFavoritesStore(client: FavoritesClient) {
  let snapshot: FavoritesSnapshot = { owner: null, paths: null, error: null }
  const listeners = new Set<() => void>()
  /** Only the latest fetch may publish its result. */
  let version = 0
  let loading = false
  /** Changes still being saved, which a fetched list may not include yet. */
  const pending = new Map<string, { on: boolean }>()
  /** Per path with requests under way: the last one, and what the server last accepted. */
  const queues = new Map<string, { last: Promise<unknown>; saved: boolean | undefined }>()

  const publish = (next: Partial<FavoritesSnapshot>) => {
    snapshot = { ...snapshot, ...next }
    listeners.forEach((listener) => listener())
  }

  const withChange = (paths: string[], path: string, on: boolean) => {
    if (!on) return paths.filter((p) => p !== path)
    return paths.includes(path) ? paths : [path, ...paths]
  }

  const revalidate = async () => {
    const mine = ++version
    loading = true
    try {
      let paths = await client.list()
      if (mine !== version) return
      for (const [path, { on }] of pending) paths = withChange(paths, path, on)
      const current = snapshot.paths
      const same = current?.length === paths.length && paths.every((p, i) => p === current[i])
      if (!same || snapshot.error !== null) publish({ paths: same ? current : paths, error: null })
    } catch (err) {
      if (mine === version) {
        publish({ error: err instanceof Error ? err.message : 'Failed to load favorites' })
      }
    } finally {
      if (mine === version) loading = false
    }
  }

  return {
    subscribe: (listener: () => void) => {
      listeners.add(listener)
      return () => {
        listeners.delete(listener)
      }
    },
    getSnapshot: () => snapshot,
    revalidate,
    /** Load the list once per session; another session's list is dropped first. */
    ensure: (owner: unknown) => {
      if (snapshot.owner !== owner) {
        pending.clear()
        queues.clear()
        publish({ owner, paths: null, error: null })
      } else if (snapshot.paths !== null || loading) {
        return
      }
      void revalidate()
    },
    /** Star or unstar `path`, showing the change before the server confirms it. */
    set: async (path: string, on: boolean) => {
      const change = { on }
      const queue = queues.get(path) ?? {
        last: Promise.resolve(),
        saved: snapshot.paths?.includes(path),
      }
      queues.set(path, queue)
      pending.set(path, change)
      if (snapshot.paths) publish({ paths: withChange(snapshot.paths, path, on) })
      // One request per path at a time, so that the server applies them in order.
      const request = queue.last
        .catch(() => {})
        .then(() => (on ? client.add(path) : client.remove(path)))
      queue.last = request
      try {
        await request
        queue.saved = on
      } catch (err) {
        if (pending.get(path) === change && queue.saved !== undefined && snapshot.paths) {
          publish({ paths: withChange(snapshot.paths, path, queue.saved) })
        }
        throw err
      } finally {
        if (queue.last === request) queues.delete(path)
        if (pending.get(path) === change) pending.delete(path)
        void revalidate()
      }
    },
  }
}
