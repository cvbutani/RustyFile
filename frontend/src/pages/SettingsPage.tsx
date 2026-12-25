import { useCallback, useEffect, useState } from 'react'
import { Copy, Plus, Trash } from 'iconoir-react'
import { api } from '../api/client'
import BackupSettings from '../components/BackupSettings'
import { useAuth } from '../hooks/auth-context'
import { formatDate, formatSize } from '../lib/format'
import Loading from '../components/Loading'
import UsersSettings from '../components/UsersSettings'
import { field, iconButton, pageTitle, secondaryButton as buttonClass } from '../lib/ui'

interface ApiToken {
  id: number
  name: string
  prefix: string
  created_at: number
  last_used_at: number | null
  expires_at: number | null
}

interface CreatedApiToken extends ApiToken {
  /** Plaintext token, present only in the creation response. */
  token: string
}

interface TwoFactorSetup {
  secret: string
  otpauth_uri: string
}

interface SystemStats {
  files: number
  directories: number
  total_bytes: number
  trash_entries: number
  trash_bytes: number
  version_entries: number
  versions_bytes: number
  thumbnails_bytes: number
  db_bytes: number
}

function formatUnix(seconds: number | null): string {
  if (seconds === null) return 'never'
  if (seconds * 1000 <= Date.now()) return 'expired'
  return formatDate(new Date(seconds * 1000).toISOString())
}

function Section({
  title,
  hint,
  children,
}: {
  title: string
  hint?: string
  children: React.ReactNode
}) {
  return (
    <section className="border-t border-rule-strong pt-4">
      <h3 className="font-display font-semibold text-[25px] leading-tight">{title}</h3>
      {hint && <p className="text-[14px] text-ink-2 mt-0.5">{hint}</p>}
      <div className="pt-4 space-y-3">{children}</div>
    </section>
  )
}

function Field({
  value,
  onChange,
  placeholder,
  type = 'text',
}: {
  value: string
  onChange: (value: string) => void
  placeholder: string
  type?: string
}) {
  return (
    <input
      value={value}
      onChange={(e) => onChange(e.target.value)}
      placeholder={placeholder}
      aria-label={placeholder}
      type={type}
      className={field}
    />
  )
}

export default function SettingsPage() {
  const { user, logout } = useAuth()
  const isAdmin = user?.role === 'admin'
  const [tokens, setTokens] = useState<ApiToken[]>([])
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [name, setName] = useState('')
  const [creating, setCreating] = useState(false)
  const [created, setCreated] = useState<CreatedApiToken | null>(null)
  const [copied, setCopied] = useState(false)

  // Password change
  const [currentPassword, setCurrentPassword] = useState('')
  const [newPassword, setNewPassword] = useState('')
  const [confirmPassword, setConfirmPassword] = useState('')
  const [passwordBusy, setPasswordBusy] = useState(false)

  // Two-factor authentication
  const [twoFactorEnabled, setTwoFactorEnabled] = useState<boolean | null>(null)
  const [twoFactorSetup, setTwoFactorSetup] = useState<TwoFactorSetup | null>(null)
  const [otpCode, setOtpCode] = useState('')
  const [setupPassword, setSetupPassword] = useState('')
  const [tokenPassword, setTokenPassword] = useState('')
  const [recoveryCodes, setRecoveryCodes] = useState<string[] | null>(null)
  const [disablePassword, setDisablePassword] = useState('')
  const [disableCode, setDisableCode] = useState('')

  // Storage stats
  const [stats, setStats] = useState<SystemStats | null>(null)

  const load = useCallback(async () => {
    setError(null)
    try {
      const res = await api.get<{ tokens: ApiToken[] }>('/api/tokens')
      setTokens(res.tokens)
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to load API tokens')
    } finally {
      setLoading(false)
    }
  }, [])

  useEffect(() => {
    void load()
    api
      .get<{ enabled: boolean }>('/api/auth/2fa/status')
      .then((res) => setTwoFactorEnabled(res.enabled))
      .catch(() => setTwoFactorEnabled(null))
    api
      .get<SystemStats>('/api/system/stats')
      .then(setStats)
      .catch(() => setStats(null))
  }, [load])

  const handleCreate = useCallback(async () => {
    if (creating) return
    setCreating(true)
    setError(null)
    try {
      const res = await api.post<CreatedApiToken>('/api/tokens', {
        name: name.trim() || 'mobile',
        password: tokenPassword,
      })
      setTokenPassword('')
      setCreated(res)
      setCopied(false)
      setName('')
      await load()
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to create token')
    } finally {
      setCreating(false)
    }
  }, [creating, name, tokenPassword, load])

  const handleRevoke = useCallback(
    async (id: number) => {
      if (!window.confirm('Revoke this token? Clients using it will be signed out.')) return
      setError(null)
      try {
        await api.delete(`/api/tokens/${id}`)
        setTokens((prev) => prev.filter((t) => t.id !== id))
        if (created?.id === id) setCreated(null)
      } catch (err) {
        setError(err instanceof Error ? err.message : 'Failed to revoke token')
      }
    },
    [created],
  )

  const handleCopy = useCallback(async (value: string) => {
    await navigator.clipboard.writeText(value)
    setCopied(true)
  }, [])

  const handleChangePassword = useCallback(async () => {
    if (passwordBusy) return
    if (newPassword !== confirmPassword) {
      setError('New passwords do not match')
      return
    }
    setPasswordBusy(true)
    setError(null)
    setNotice(null)
    try {
      await api.post('/api/auth/password', {
        current_password: currentPassword,
        new_password: newPassword,
      })
      setCurrentPassword('')
      setNewPassword('')
      setConfirmPassword('')
      setNotice('Password updated')
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to change password')
    } finally {
      setPasswordBusy(false)
    }
  }, [passwordBusy, currentPassword, newPassword, confirmPassword])

  const handleSetup2fa = useCallback(async () => {
    setError(null)
    setNotice(null)
    try {
      const res = await api.post<TwoFactorSetup>('/api/auth/2fa/setup', {
        password: setupPassword,
      })
      setSetupPassword('')
      setTwoFactorSetup(res)
      setRecoveryCodes(null)
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to start 2FA setup')
    }
  }, [setupPassword])

  const handleEnable2fa = useCallback(async () => {
    setError(null)
    try {
      const res = await api.post<{ recovery_codes: string[] }>('/api/auth/2fa/enable', {
        code: otpCode.trim(),
      })
      setRecoveryCodes(res.recovery_codes)
      setTwoFactorSetup(null)
      setTwoFactorEnabled(true)
      setOtpCode('')
      setNotice('Two-factor authentication enabled. Existing API tokens were revoked.')
      setCreated(null)
      await load()
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to enable 2FA')
    }
  }, [otpCode, load])

  const handleDisable2fa = useCallback(async () => {
    setError(null)
    try {
      await api.post('/api/auth/2fa/disable', {
        password: disablePassword,
        otp: disableCode.trim(),
      })
      setDisablePassword('')
      setDisableCode('')
      setTwoFactorEnabled(false)
      setRecoveryCodes(null)
      setNotice('Two-factor authentication disabled')
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to disable 2FA')
    }
  }, [disablePassword, disableCode])

  return (
    <div className="flex-1 overflow-y-auto p-4 md:p-8">
      <div className="max-w-[840px] mx-auto space-y-8">
        <header>
          <h2 className={pageTitle}>Settings</h2>
          <p className="text-[15px] text-ink-2 mt-2">
            Account security and API access for mobile and third-party clients
          </p>
        </header>

        {error && (
          <div role="alert" className="rounded-[10px] border border-danger px-4 py-2.5 text-[14px] text-danger">
            {error}
          </div>
        )}
        {notice && (
          <div role="status" className="rounded-[10px] border border-rule bg-surface px-4 py-2.5 text-[14px]">
            {notice}
          </div>
        )}

        {user && (
          <Section title="Account" hint={`Signed in as ${user.username}`}>
            <button type="button" onClick={logout} className={buttonClass}>
              Sign out
            </button>
          </Section>
        )}

        {user?.role === 'admin' && (
          <Section title="Users" hint="Each has a private folder; everyone shares the Shared folder">
            <UsersSettings currentUserId={user.id} />
          </Section>
        )}

        <Section title="Password" hint="Used for the web session and to manage 2FA">
          <Field
            value={currentPassword}
            onChange={setCurrentPassword}
            placeholder="Current password"
            type="password"
          />
          <Field
            value={newPassword}
            onChange={setNewPassword}
            placeholder="New password"
            type="password"
          />
          <Field
            value={confirmPassword}
            onChange={setConfirmPassword}
            placeholder="Confirm new password"
            type="password"
          />
          <button
            type="button"
            onClick={() => void handleChangePassword()}
            disabled={passwordBusy || !currentPassword || !newPassword}
            className={buttonClass}
          >
            {passwordBusy ? 'Updating…' : 'Update password'}
          </button>
        </Section>

        <Section
          title="Two-Factor Authentication"
          hint={
            twoFactorEnabled === null
              ? 'Status unknown'
              : twoFactorEnabled
                ? 'Enabled (TOTP)'
                : 'Disabled'
          }
        >
          {recoveryCodes && (
            <div className="rounded-[10px] border border-accent bg-accent-tint p-3 space-y-2">
              <p className="text-[14px] font-semibold text-accent">
                Save these recovery codes now — they are shown only once.
              </p>
              <div className="grid grid-cols-2 gap-1">
                {recoveryCodes.map((code) => (
                  <code key={code} className="font-mono text-[12px] text-ink">
                    {code}
                  </code>
                ))}
              </div>
            </div>
          )}

          {twoFactorEnabled === false && !twoFactorSetup && (
            <div className="space-y-3">
              <p className="text-[14px] text-ink-2">
                Enabling 2FA revokes all existing API tokens.
              </p>
              <Field
                value={setupPassword}
                onChange={setSetupPassword}
                placeholder="Current password"
                type="password"
              />
              <button
                type="button"
                onClick={() => void handleSetup2fa()}
                disabled={!setupPassword}
                className={buttonClass}
              >
                Set up 2FA
              </button>
            </div>
          )}

          {twoFactorSetup && (
            <div className="space-y-3">
              <p className="text-[14px] text-ink-2">
                Add this secret to your authenticator app, then enter the 6-digit code.
              </p>
              <code className="block break-all font-mono text-[12px] text-ink bg-surface border border-rule rounded-lg px-2.5 py-2">
                {twoFactorSetup.secret}
              </code>
              <Field value={otpCode} onChange={setOtpCode} placeholder="6-digit code" />
              <button type="button" onClick={() => void handleEnable2fa()} className={buttonClass}>
                Enable 2FA
              </button>
            </div>
          )}

          {twoFactorEnabled && (
            <div className="space-y-3">
              <Field
                value={disablePassword}
                onChange={setDisablePassword}
                placeholder="Password"
                type="password"
              />
              <Field
                value={disableCode}
                onChange={setDisableCode}
                placeholder="TOTP code (or a recovery code)"
              />
              <button
                type="button"
                onClick={() => void handleDisable2fa()}
                disabled={!disablePassword || !disableCode}
                className={buttonClass}
              >
                Disable 2FA
              </button>
            </div>
          )}
        </Section>

        <Section title="Storage" hint="Usage of the data root and internal directories">
          {stats ? (
            <dl className="grid grid-cols-1 sm:grid-cols-2 gap-x-8 gap-y-2">
              {(
                [
                  ['Files', `${stats.files} (${stats.directories} dirs)`],
                  ['Data', formatSize(stats.total_bytes)],
                  ['Trash', `${stats.trash_entries} · ${formatSize(stats.trash_bytes)}`],
                  ['Versions', `${stats.version_entries} · ${formatSize(stats.versions_bytes)}`],
                  ['Thumbnails', formatSize(stats.thumbnails_bytes)],
                  ['Database', formatSize(stats.db_bytes)],
                ] as const
              ).map(([label, value]) => (
                <div key={label} className="flex items-center justify-between gap-4 border-b border-rule pb-1.5">
                  <dt className="font-mono text-[11px] uppercase tracking-[0.085em] text-ink-2">
                    {label}
                  </dt>
                  <dd className="font-mono text-[12px] text-ink">{value}</dd>
                </div>
              ))}
            </dl>
          ) : (
            <p className="text-[14px] text-ink-2">Unavailable</p>
          )}
        </Section>

        {isAdmin && <BackupSettings />}

        <Section title="API Tokens" hint="For mobile clients: Authorization: Bearer rf_…">
          <div className="flex flex-col sm:flex-row gap-2">
            <Field value={name} onChange={setName} placeholder="Token name (e.g. phone)" />
            <Field
              value={tokenPassword}
              onChange={setTokenPassword}
              placeholder="Current password"
              type="password"
            />
            <button
              type="button"
              onClick={() => void handleCreate()}
              disabled={creating || !tokenPassword}
              className={`${buttonClass} flex items-center justify-center gap-2`}
            >
              <Plus width={14} height={14} strokeWidth={2} />
              {creating ? 'Creating…' : 'Create token'}
            </button>
          </div>

          {created && (
            <div className="rounded-[10px] border border-accent bg-accent-tint p-3 space-y-2">
              <p className="text-[14px] font-semibold text-accent">
                Copy this token now — it is shown only once.
              </p>
              <div className="flex items-center gap-2">
                <code className="flex-1 min-w-0 truncate font-mono text-[12px] text-ink bg-surface border border-rule rounded-lg px-2.5 py-2">
                  {created.token}
                </code>
                <button
                  type="button"
                  onClick={() => void handleCopy(created.token)}
                  className={iconButton}
                  aria-label="Copy token"
                  title="Copy"
                >
                  <Copy width={15} height={15} strokeWidth={2} />
                </button>
              </div>
              {copied && (
                <span className="text-[13px] text-ink-2">
                  Copied to clipboard
                </span>
              )}
            </div>
          )}

          {loading ? (
            <Loading fill={false} />
          ) : tokens.length === 0 ? (
            <p className="text-[14px] text-ink-2">No API tokens</p>
          ) : (
            <ul className="divide-y divide-rule border-t border-rule">
              {tokens.map((token) => (
                <li key={token.id} className="py-3 flex items-center gap-3">
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-2">
                      <span className="text-[16px] font-medium truncate">
                        {token.name}
                      </span>
                      <code className="font-mono text-[12px] text-ink-2">
                        {token.prefix}…
                      </code>
                    </div>
                    <div className="font-mono text-[12px] text-ink-2 mt-0.5">
                      Created {formatUnix(token.created_at)} · last used{' '}
                      {formatUnix(token.last_used_at)} · expires {formatUnix(token.expires_at)}
                    </div>
                  </div>
                  <button
                    type="button"
                    onClick={() => void handleRevoke(token.id)}
                    className={iconButton}
                    aria-label={`Revoke ${token.name}`}
                    title="Revoke"
                  >
                    <Trash width={14} height={14} strokeWidth={2} />
                  </button>
                </li>
              ))}
            </ul>
          )}
        </Section>

        <p className="text-[13px] text-ink-2 leading-relaxed">
          Send tokens as <code className="text-ink">Authorization: Bearer rf_…</code>.
          Keep them on the device only; revoke a token if it leaks.
        </p>
      </div>
    </div>
  )
}
