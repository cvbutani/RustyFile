import { useState, useEffect, useCallback } from 'react'
import type { ReactNode } from 'react'
import { api } from '../api/client'
import { markRefreshed, startKeepAlive, withSessionLock } from '../lib/session'
import type { User, AuthResponse, SetupStatus } from '../lib/types'
import { AuthContext } from './auth-context'

export function AuthProvider({ children }: { children: ReactNode }) {
  const [user, setUser] = useState<User | null>(null)
  const [loading, setLoading] = useState(true)
  const [setupRequired, setSetupRequired] = useState<boolean | null>(null)

  useEffect(() => {
    const handleExpired = () => {
      setUser(null)
    }
    window.addEventListener('rustyfile:auth-expired', handleExpired)

    const init = async () => {
      try {
        const status = await api.get<SetupStatus>('/api/setup/status')
        setSetupRequired(status.setup_required)
        if (!status.setup_required) {
          // Attempt refresh — the HttpOnly cookie carries the session.
          try {
            const res = await api.refreshSession()
            setUser(res.user)
          } catch {
            // No valid session
          }
        }
      } catch {
        // Server unreachable
      } finally {
        setLoading(false)
      }
    }
    init()

    return () => {
      window.removeEventListener('rustyfile:auth-expired', handleExpired)
    }
  }, [])

  const signedIn = user !== null
  useEffect(() => {
    if (!signedIn) return
    return startKeepAlive(
      () => api.post('/api/auth/refresh'),
      () => setUser(null),
    )
  }, [signedIn])

  const login = useCallback(
    async (username: string, password: string) => {
      const res = await api.post<AuthResponse>('/api/auth/login', {
        username,
        password,
      })
      markRefreshed()
      setUser(res.user)
      setSetupRequired(false)
    },
    [],
  )

  const setupAdmin = useCallback(
    async (username: string, password: string) => {
      const res = await api.post<AuthResponse>('/api/setup/admin', {
        username,
        password,
        password_confirm: password,
      })
      markRefreshed()
      setUser(res.user)
      setSetupRequired(false)
    },
    [],
  )

  const logout = useCallback(() => {
    setUser(null)
    // After any refresh in flight, or its new cookie would outlive the logout.
    withSessionLock(() => api.post('/api/auth/logout')).catch((err) => {
      if (import.meta.env.DEV) console.warn('Logout request failed:', err)
    })
  }, [])

  return (
    <AuthContext.Provider
      value={{ user, loading, setupRequired, login, setupAdmin, logout }}
    >
      {children}
    </AuthContext.Provider>
  )
}
