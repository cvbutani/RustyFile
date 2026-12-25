// Session keep-alive, free of React and of value imports so `node --test` can load it.
//
// The server replaces the session key on every refresh, and treats a second
// refresh with the replaced key as theft: it revokes the session. So refreshes
// must never overlap, neither within a tab nor between tabs.

/** The shortest configurable session lifetime is 1 hour; refresh well inside it. */
export const REFRESH_AFTER_MS = 20 * 60 * 1000
const CHECK_EVERY_MS = 60 * 1000
const STORAGE_KEY = 'rustyfile:refreshed-at'

let queue: Promise<unknown> = Promise.resolve()
let refreshedAt = 0

/**
 * Run `task` after every earlier one has settled. Web Locks extends this across
 * tabs, but only exists on HTTPS and localhost; elsewhere it is per tab.
 */
export function withSessionLock<T>(task: () => Promise<T>): Promise<T> {
  const locks = globalThis.navigator?.locks
  if (locks) return locks.request('rustyfile:session', task) as Promise<T>
  const run = queue.then(() => task())
  queue = run.catch(() => {})
  return run
}

/** Record that the session cookie is new. Shared with other tabs, as the cookie is. */
export function markRefreshed(): void {
  refreshedAt = Date.now()
  try {
    globalThis.localStorage?.setItem(STORAGE_KEY, String(refreshedAt))
  } catch {
    // Storage blocked: each tab keeps its own time.
  }
}

function lastRefreshed(): number {
  try {
    return Number(globalThis.localStorage?.getItem(STORAGE_KEY)) || refreshedAt
  } catch {
    return refreshedAt
  }
}

/**
 * Refresh the session periodically until the returned stop function is called.
 * `onExpired` runs when the server no longer accepts the session.
 */
export function startKeepAlive(refresh: () => Promise<unknown>, onExpired: () => void): () => void {
  const check = () => {
    withSessionLock(async () => {
      // Checked inside the lock: another tab may have just refreshed.
      if (Math.abs(Date.now() - lastRefreshed()) < REFRESH_AFTER_MS) return
      await refresh()
      markRefreshed()
    }).catch((err: { status?: number }) => {
      // Anything but a refusal (offline, server restarting) is retried next time.
      if (err?.status === 401) onExpired()
    })
  }

  const timer = setInterval(check, CHECK_EVERY_MS)
  // Timers stall while a machine sleeps or a tab is throttled.
  globalThis.document?.addEventListener('visibilitychange', check)
  globalThis.window?.addEventListener('online', check)
  return () => {
    clearInterval(timer)
    globalThis.document?.removeEventListener('visibilitychange', check)
    globalThis.window?.removeEventListener('online', check)
  }
}
