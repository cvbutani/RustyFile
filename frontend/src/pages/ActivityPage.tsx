import { useCallback, useEffect, useState } from 'react'
import { Refresh } from 'iconoir-react'
import { api } from '../api/client'
import Loading from '../components/Loading'
import { clientLabel, describeActivity, type ActivityEntry, type ActivityPage as Page } from '../lib/activity'
import { formatDate } from '../lib/format'
import { latestOnly } from '../lib/latest'
import { errorBanner, iconButton, meta, pageTitle, secondaryButton } from '../lib/ui'

export default function ActivityPage() {
  const [entries, setEntries] = useState<ActivityEntry[] | null>(null)
  const [before, setBefore] = useState<number | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [loadingMore, setLoadingMore] = useState(false)
  const [latest] = useState(latestOnly)

  const fetchPage = useCallback(
    (older: ActivityEntry[], cursor: number | null) =>
      latest(
        api.get<Page>(cursor === null ? '/api/activity' : `/api/activity?before=${cursor}`),
        (page) => {
          setEntries([...older, ...page.entries])
          setBefore(page.next_before)
          setError(null)
        },
        (err: unknown) => {
          setError(err instanceof Error ? err.message : 'Failed to load activity')
        },
      ),
    [latest],
  )

  useEffect(() => {
    void fetchPage([], null)
  }, [fetchPage])

  const loadMore = async () => {
    if (!entries || before === null) return
    setLoadingMore(true)
    await fetchPage(entries, before)
    setLoadingMore(false)
  }

  return (
    <div className="flex-1 flex flex-col overflow-hidden">
      {error && (
        <div role="alert" className={errorBanner}>
          <span className="flex-1">{error}</span>
        </div>
      )}

      <header className="flex items-center justify-between gap-3 px-4 md:px-6 py-4 border-b border-rule">
        <h2 className={pageTitle}>Activity</h2>
        <button
          type="button"
          onClick={() => void fetchPage([], null)}
          className={iconButton}
          aria-label="Refresh activity"
          title="Refresh"
        >
          <Refresh width={20} height={20} strokeWidth={1.8} />
        </button>
      </header>

      <div className="flex-1 overflow-y-auto pb-6">
        {entries === null ? (
          !error && <Loading />
        ) : entries.length === 0 ? (
          <p className="py-12 px-6 text-center text-[15px] text-ink-2">Nothing has happened yet.</p>
        ) : (
          <ul className="divide-y divide-rule border-b border-rule">
            {entries.map((entry) => (
              <li key={entry.id} className="px-4 md:px-6 py-3">
                <p className="text-[15px] break-words">
                  <span className="font-semibold">{entry.username}</span> {describeActivity(entry)}
                </p>
                <p className={`${meta} mt-0.5`}>
                  {formatDate(new Date(entry.ts * 1000).toISOString())} · {clientLabel(entry.client)}
                </p>
              </li>
            ))}
          </ul>
        )}
        {before !== null && (
          <div className="pt-4 flex justify-center">
            <button type="button" onClick={() => void loadMore()} disabled={loadingMore} className={secondaryButton}>
              {loadingMore ? 'Loading…' : 'Show older'}
            </button>
          </div>
        )}
      </div>
    </div>
  )
}
