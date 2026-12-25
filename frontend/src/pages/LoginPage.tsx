import { useState } from 'react'
import type { FormEvent } from 'react'
import { useNavigate, Navigate } from 'react-router'
import { LogIn } from 'iconoir-react'
import { useAuth } from '../hooks/auth-context'
import { ApiClientError } from '../api/client'
import Brand from '../components/Brand'
import { field, primaryButton } from '../lib/ui'

export default function LoginPage() {
  const { user, setupRequired, login, setupAdmin } = useAuth()
  const navigate = useNavigate()

  const [username, setUsername] = useState('')
  const [password, setPassword] = useState('')
  const [error, setError] = useState('')
  const [submitting, setSubmitting] = useState(false)

  // Redirect already-authenticated users to browse
  if (user && !setupRequired) {
    return <Navigate to="/browse" replace />
  }

  const isSetup = setupRequired === true

  async function handleSubmit(e: FormEvent) {
    e.preventDefault()
    setError('')
    setSubmitting(true)

    try {
      if (isSetup) {
        await setupAdmin(username, password)
      } else {
        await login(username, password)
      }
      navigate('/browse')
    } catch (err) {
      if (err instanceof ApiClientError) {
        setError(err.message)
      } else {
        setError("Couldn't reach that server.")
      }
    } finally {
      setSubmitting(false)
    }
  }

  return (
    <div className="flex items-center justify-center min-h-screen px-4">
      <form onSubmit={handleSubmit} className="w-full max-w-[400px]">
        <Brand size={46} />
        <h1 className="mt-10 mb-8 font-display font-semibold text-[52px] leading-[0.94] max-w-[14ch]">
          {isSetup ? 'Create admin account' : 'Sign in to your files'}
        </h1>

        <div className="space-y-4">
          <div>
            <label htmlFor="username" className="block text-[14px] font-semibold text-ink-2 mb-1.5">
              Username
            </label>
            <input
              id="username"
              type="text"
              value={username}
              onChange={(e) => setUsername(e.target.value)}
              className={`${field} !h-[54px]`}
              autoComplete="username"
              autoFocus
              required
            />
          </div>

          <div>
            <label htmlFor="password" className="block text-[14px] font-semibold text-ink-2 mb-1.5">
              Password
            </label>
            <input
              id="password"
              type="password"
              value={password}
              onChange={(e) => setPassword(e.target.value)}
              className={`${field} !h-[54px]`}
              autoComplete={isSetup ? 'new-password' : 'current-password'}
              required
            />
          </div>

          {error && (
            <p role="alert" className="text-[14px] text-danger">
              {error}
            </p>
          )}

          <button type="submit" disabled={submitting} className={`${primaryButton} !h-[54px] w-full`}>
            <LogIn width={18} height={18} strokeWidth={1.8} />
            {isSetup ? 'Create account' : 'Sign in'}
          </button>
        </div>
      </form>
    </div>
  )
}
