import { useCallback, useEffect, useState } from 'react'
import { api } from '../api/client'
import PathList, { type PathItem } from '../components/PathList'
import { latestOnly } from '../lib/latest'

export default function RecentPage() {
  const [items, setItems] = useState<PathItem[] | null>(null)
  const [error, setError] = useState<string | null>(null)

  const [latest] = useState(latestOnly)

  const load = useCallback(
    () =>
      latest(
        api.get<{ entries: PathItem[] }>('/api/recent?limit=100'),
        (res) => {
          setItems(res.entries)
          setError(null)
        },
        (err: unknown) => {
          setError(err instanceof Error ? err.message : 'Failed to load recent files')
        },
      ),
    [latest],
  )

  useEffect(() => {
    void load()
  }, [load])

  return (
    <PathList
      title="Recent"
      dateLabel="Changed"
      emptyTitle="Nothing recent"
      emptyHint="Files and folders you add or change show up here."
      viewKey="recent"
      items={items}
      loadError={error}
      reload={load}
    />
  )
}
