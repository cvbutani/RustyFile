import { useEffect, useMemo, useSyncExternalStore } from 'react'
import { Star } from 'iconoir-react'
import { api } from '../../api/client'
import { useAuth } from '../../hooks/auth-context'
import { LOOKUP_CONCURRENCY, mapLimit } from '../../lib/entryLookup'
import { createFavoritesStore } from '../../lib/favoritesStore'
import type { FileAction } from '../../lib/fileActions'
import { encodeFsPath } from '../../lib/paths'
import type { FileEntry } from '../../lib/types'

export const favoritesStore = createFavoritesStore({
  list: async () => (await api.get<{ favorites: string[] }>('/api/favorites')).favorites,
  add: (path) => api.put(`/api/favorites/${encodeFsPath(path)}`),
  remove: (path) => api.delete(`/api/favorites/${encodeFsPath(path)}`),
})

/** The signed-in session's favorites; `paths` is null until loaded. */
export function useFavorites() {
  // A new `user` object means a new sign-in, so it identifies the session.
  const { user } = useAuth()
  const snapshot = useSyncExternalStore(favoritesStore.subscribe, favoritesStore.getSnapshot)
  useEffect(() => {
    favoritesStore.ensure(user)
  }, [user])
  const current = snapshot.owner === user
  return { paths: current ? snapshot.paths : null, error: current ? snapshot.error : null }
}

/** Star and unstar. The returned array keeps its identity until the favorites change. */
export function useStarActions(): FileAction[] {
  const { paths } = useFavorites()

  return useMemo(() => {
    const starred = new Set(paths)
    const allStarred = (entries: FileEntry[]) => entries.every((e) => starred.has(e.path))
    return [
      {
        id: 'favorite',
        label: (entries) => (allStarred(entries) ? 'Remove from favorites' : 'Add to favorites'),
        icon: Star,
        bulk: true,
        onMenuOpen: () => void favoritesStore.revalidate(),
        run: async (entries, ctx) => {
          const on = !allStarred(entries)
          const changing = entries.filter((e) => starred.has(e.path) !== on)
          const results = await mapLimit(changing, LOOKUP_CONCURRENCY, (e) =>
            favoritesStore.set(e.path, on),
          )
          const failed = results.filter((r) => r.status === 'rejected')
          if (failed.length === 1 && changing.length === 1) throw failed[0].reason
          if (failed.length > 0) {
            throw new Error(`${failed.length} of ${changing.length} item(s) failed to update`)
          }
          const what = entries.length === 1 ? entries[0].name : `${entries.length} items`
          ctx.reportNotice(`${on ? 'Added' : 'Removed'} ${what} ${on ? 'to' : 'from'} favorites`)
        },
      },
    ]
  }, [paths])
}
