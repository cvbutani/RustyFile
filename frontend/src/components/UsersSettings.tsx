import { useCallback, useEffect, useState } from 'react'
import { api } from '../api/client'
import { formatSize } from '../lib/format'
import { dangerButton, field, meta, secondaryButton } from '../lib/ui'
import type { User } from '../lib/types'

/** An account as an administrator sees it. */
interface ManagedUser extends User {
  /** The first admin, whose folder is the storage root. */
  owner: boolean
}

const GIB = 1024 ** 3

/** Bytes for a quota typed in GB; empty or 0 is unlimited. Null if unreadable. */
function quotaBytes(input: string): number | null {
  if (!input.trim()) return 0
  const gib = Number(input)
  return Number.isFinite(gib) && gib >= 0 ? Math.round(gib * GIB) : null
}

/** The user list and the form for a new one. Shown to administrators only. */
export default function UsersSettings({ currentUserId }: { currentUserId: number }) {
  const [users, setUsers] = useState<ManagedUser[]>([])
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const [username, setUsername] = useState('')
  const [password, setPassword] = useState('')
  const [quota, setQuota] = useState('')
  const [isAdmin, setIsAdmin] = useState(false)
  /** The user whose row is open for changes. */
  const [editing, setEditing] = useState<number | null>(null)
  const [newPassword, setNewPassword] = useState('')
  const [newQuota, setNewQuota] = useState('')

  const load = useCallback(async () => {
    try {
      const res = await api.get<{ users: ManagedUser[] }>('/api/users')
      setUsers(res.users)
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to load users')
    }
  }, [])

  useEffect(() => {
    void load()
  }, [load])

  const run = async (work: () => Promise<unknown>) => {
    if (busy) return false
    setBusy(true)
    setError(null)
    try {
      await work()
      await load()
      return true
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Request failed')
      return false
    } finally {
      setBusy(false)
    }
  }

  const create = async () => {
    const bytes = quotaBytes(quota)
    if (bytes === null) {
      setError('Quota must be a number of GB')
      return
    }
    const done = await run(() =>
      api.post('/api/users', {
        username: username.trim(),
        password,
        role: isAdmin ? 'admin' : 'user',
        quota_bytes: bytes,
      }),
    )
    if (done) {
      setUsername('')
      setPassword('')
      setQuota('')
      setIsAdmin(false)
    }
  }

  const update = (id: number, body: Record<string, unknown>) =>
    run(() => api.patch(`/api/users/${id}`, body))

  const remove = (user: ManagedUser) => {
    if (!window.confirm(`Delete the account "${user.username}"? They will be signed out.`)) return
    const files = window.confirm(
      `Also permanently delete ${user.username}'s private files, their history and trash?\n\nOK deletes the files. Cancel keeps them on the server's disk.`,
    )
    void run(() => api.delete(`/api/users/${user.id}${files ? '?delete_files=true' : ''}`))
  }

  const open = (user: ManagedUser) => {
    setEditing(editing === user.id ? null : user.id)
    setNewPassword('')
    setNewQuota(user.quota_bytes ? String(+(user.quota_bytes / GIB).toFixed(2)) : '')
  }

  const saveQuota = (user: ManagedUser) => {
    const bytes = quotaBytes(newQuota)
    if (bytes === null) setError('Quota must be a number of GB')
    else void update(user.id, { quota_bytes: bytes })
  }

  return (
    <div className="space-y-3">
      {error && (
        <div role="alert" className="rounded-[10px] border border-danger px-4 py-2.5 text-[14px] text-danger">
          {error}
        </div>
      )}

      <ul className="divide-y divide-rule border-y border-rule">
        {users.map((user) => {
          const myself = user.id === currentUserId
          // The first admin's account is theirs alone to change.
          const locked = user.owner && !myself
          return (
            <li key={user.id} className="py-3 space-y-3">
              <div className="flex items-center gap-3">
                <div className="min-w-0 flex-1">
                  <p className="text-[16px] font-medium truncate">
                    {user.username}
                    {myself && ' (you)'}
                  </p>
                  <p className={meta}>
                    {user.owner ? 'Owner' : user.role === 'admin' ? 'Admin' : 'User'}
                    {user.disabled && ' · disabled'}
                    {user.quota_bytes ? ` · quota ${formatSize(user.quota_bytes)}` : ''}
                  </p>
                </div>
                {!locked && (
                  <button
                    type="button"
                    onClick={() => open(user)}
                    className={secondaryButton}
                    aria-expanded={editing === user.id}
                    aria-label={`Manage ${user.username}`}
                  >
                    Manage
                  </button>
                )}
              </div>

              {editing === user.id && (
                <div className="space-y-2">
                  <div className="flex flex-col sm:flex-row gap-2">
                    <input
                      value={newQuota}
                      onChange={(e) => setNewQuota(e.target.value)}
                      placeholder="Quota in GB (empty: unlimited)"
                      aria-label="Quota in GB"
                      inputMode="decimal"
                      className={field}
                    />
                    <button type="button" onClick={() => saveQuota(user)} disabled={busy} className={secondaryButton}>
                      Save quota
                    </button>
                  </div>
                  {!myself && (
                    <>
                      <div className="flex flex-col sm:flex-row gap-2">
                        <input
                          value={newPassword}
                          onChange={(e) => setNewPassword(e.target.value)}
                          placeholder="New password"
                          aria-label="New password"
                          type="password"
                          autoComplete="new-password"
                          className={field}
                        />
                        <button
                          type="button"
                          onClick={() =>
                            void update(user.id, { password: newPassword }).then((done) => {
                              if (done) setNewPassword('')
                            })
                          }
                          disabled={busy || !newPassword}
                          className={secondaryButton}
                        >
                          Reset password
                        </button>
                      </div>
                      <div className="flex flex-wrap gap-2">
                        <button
                          type="button"
                          onClick={() => void update(user.id, { role: user.role === 'admin' ? 'user' : 'admin' })}
                          disabled={busy}
                          className={secondaryButton}
                        >
                          {user.role === 'admin' ? 'Remove admin' : 'Make admin'}
                        </button>
                        <button
                          type="button"
                          onClick={() => void update(user.id, { disabled: !user.disabled })}
                          disabled={busy}
                          className={secondaryButton}
                        >
                          {user.disabled ? 'Enable' : 'Disable'}
                        </button>
                        <button type="button" onClick={() => remove(user)} disabled={busy} className={dangerButton}>
                          Delete
                        </button>
                      </div>
                    </>
                  )}
                </div>
              )}
            </li>
          )
        })}
      </ul>

      <div className="flex flex-col sm:flex-row gap-2">
        <input
          value={username}
          onChange={(e) => setUsername(e.target.value)}
          placeholder="Username"
          aria-label="New user's name"
          autoComplete="off"
          className={field}
        />
        <input
          value={password}
          onChange={(e) => setPassword(e.target.value)}
          placeholder="Password"
          aria-label="New user's password"
          type="password"
          autoComplete="new-password"
          className={field}
        />
        <input
          value={quota}
          onChange={(e) => setQuota(e.target.value)}
          placeholder="Quota in GB (optional)"
          aria-label="New user's quota in GB"
          inputMode="decimal"
          className={field}
        />
      </div>
      <div className="flex items-center gap-4">
        <label className="flex items-center gap-2 text-[14px]">
          <input type="checkbox" checked={isAdmin} onChange={(e) => setIsAdmin(e.target.checked)} />
          Administrator
        </label>
        <button
          type="button"
          onClick={() => void create()}
          disabled={busy || !username.trim() || !password}
          className={secondaryButton}
        >
          Add user
        </button>
      </div>
    </div>
  )
}
