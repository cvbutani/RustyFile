import { useEffect, useMemo } from 'react'
import PathList from '../components/PathList'
import { favoritesStore, useFavorites } from '../components/actions/useStarActions'

export default function FavoritesPage() {
  const { paths, error } = useFavorites()
  const items = useMemo(() => paths?.map((path) => ({ path })) ?? null, [paths])

  // The list may have changed elsewhere since it was first loaded.
  useEffect(() => {
    void favoritesStore.revalidate()
  }, [])

  return (
    <PathList
      title="Favorites"
      dateLabel="Modified"
      emptyTitle="No favorites yet"
      emptyHint="Use a file's or folder's menu to add it here."
      viewKey="favorites"
      items={items}
      loadError={error}
      reload={favoritesStore.revalidate}
    />
  )
}
