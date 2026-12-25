import { useCallback, useEffect, useState } from 'react'
import { Refresh, Trash } from 'iconoir-react'
import { api } from '../api/client'
import Loading from '../components/Loading'
import { formatDate } from '../lib/format'
import { shareState, type Share } from '../lib/shares'
import { errorBanner, iconButton, meta, pageTitle } from '../lib/ui'

function formatUnix(seconds: number): string {
  return formatDate(new Date(seconds * 1000).toISOString())
}

function describe(share: Share, now: number): string {
  const parts = [shareState(share, now), `by ${share.created_by}`]
  if (share.has_password) parts.push('Password')
  if (share.expires_at !== null) parts.push(`Expires ${formatUnix(share.expires_at)}`)
  parts.push(
    share.max_downloads === null
      ? `${share.download_count} downloads`
      : `${share.download_count} of ${share.max_downloads} downloads`,
  )
  return parts.join(' · ')
}

export default function SharesPage() {
  const [loaded, setLoaded] = useState<{ shares: Share[]; at: number } | null>(null)
  const [error, setError] = useState<string | null>(null)

  const reload = useCallback(
    () =>
      api.get<{ shares: Share[] }>('/api/shares').then(
        (res) => {
          setLoaded({ shares: res.shares, at: Date.now() / 1000 })
          setError(null)
        },
        (err: unknown) => {
          setError(err instanceof Error ? err.message : 'Failed to load share links')
        },
      ),
    [],
  )

  useEffect(() => {
    void reload()
  }, [reload])

  const revoke = async (share: Share) => {
    const what = share.path ?? 'this item'
    if (!window.confirm(`Revoke the link to "${what}"? Anyone who has it loses access.`)) return
    try {
      await api.delete(`/api/shares/${share.id}`)
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to revoke the link')
      return
    }
    await reload()
  }

  return (
    <div className="flex-1 flex flex-col overflow-hidden">
      {error && (
        <div role="alert" className={errorBanner}>
          <span className="flex-1">{error}</span>
        </div>
      )}

      <header className="flex items-center justify-between gap-3 px-4 md:px-6 py-4 border-b border-rule">
        <h2 className={pageTitle}>Shared links</h2>
        <button
          type="button"
          onClick={() => void reload()}
          className={iconButton}
          aria-label="Refresh share links"
          title="Refresh"
        >
          <Refresh width={20} height={20} strokeWidth={1.8} />
        </button>
      </header>

      <div className="flex-1 overflow-y-auto pb-6">
        {loaded === null ? (
          !error && <Loading />
        ) : loaded.shares.length === 0 ? (
          <p className="py-12 px-6 text-center text-[15px] text-ink-2">
            No links yet. Create one from the menu of a file or folder.
          </p>
        ) : (
          <ul className="divide-y divide-rule border-b border-rule">
            {loaded.shares.map((share) => (
              <li key={share.id} className="flex items-center gap-3 px-4 md:px-6 py-3">
                <div className="min-w-0 flex-1">
                  <p className="text-[15px] font-medium break-words">
                    {share.path ?? 'No longer available to you'}
                    {share.is_dir && share.path !== null ? '/' : ''}
                  </p>
                  <p className={`${meta} mt-0.5`}>{describe(share, loaded.at)}</p>
                </div>
                <button
                  type="button"
                  onClick={() => void revoke(share)}
                  className={`${iconButton} !text-danger`}
                  aria-label={`Revoke the link to ${share.path ?? 'an unavailable item'}`}
                  title="Revoke"
                >
                  <Trash width={20} height={20} strokeWidth={1.8} />
                </button>
              </li>
            ))}
          </ul>
        )}
      </div>
    </div>
  )
}
