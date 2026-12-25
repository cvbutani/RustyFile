// Session keep-alive, free of React and of value imports so `node --test` can load it.
//
// The server replaces the session key on every refresh, and treats a second
// refresh with the replaced key as theft: it revokes the session. So refreshes
// must never overlap, neither within a tab nor between tabs.

/** The shortest configurable session lifetime is 1 hour; refresh well inside it. */
export const REFRESH_AFTER_MS = 20 * 60 * 1000
const CHECK_EVERY_MS = 60 * 1000
const STORAGE_KEY = 'rustyfile:refreshed-at'
const LOCK_NAME = 'rustyfile:session'
const LEASE_KEY = 'rustyfile:lease'
/** How long a lease outlives a tab that stopped renewing it. */
const LEASE_MS = 10 * 1000
/** Time for a competing write to show up before a claim counts. */
const SETTLE_MS = 50
const POLL_MS = 50
const ROTATION_WAIT_MS = 2000

let queue: Promise<unknown> = Promise.resolve()
let refreshedAt = 0
const tabId = Math.random().toString(36).slice(2)

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms))

/** The tab holding an unexpired lease, or null. */
function leaseHolder(): string | null {
  try {
    const [owner, until] = globalThis.localStorage?.getItem(LEASE_KEY)?.split(':') ?? []
    const left = Number(until) - Date.now()
    // The upper bound discards a lease written before the clock was set back.
    return left > 0 && left <= LEASE_MS ? owner : null
  } catch {
    return null
  }
}

function writeLease(): void {
  try {
    globalThis.localStorage?.setItem(LEASE_KEY, `${tabId}:${Date.now() + LEASE_MS}`)
  } catch {
    // Storage blocked: nothing to coordinate through.
  }
}

/**
 * Cross-tab exclusion without Web Locks. localStorage has no compare-and-swap,
 * so a claim is written, left to settle, and only then trusted.
 */
async function underLease<T>(task: () => Promise<T>): Promise<T> {
  for (;;) {
    const holder = leaseHolder()
    if (holder && holder !== tabId) {
      await sleep(POLL_MS)
      continue
    }
    writeLease()
    await sleep(SETTLE_MS)
    const winner = leaseHolder()
    // null: storage is unavailable.
    if (winner === tabId || winner === null) break
  }
  const renew = setInterval(writeLease, LEASE_MS / 4)
  try {
    return await task()
  } finally {
    clearInterval(renew)
    try {
      if (leaseHolder() === tabId) globalThis.localStorage?.removeItem(LEASE_KEY)
    } catch {
      // Storage blocked: the lease expires by itself.
    }
  }
}

/**
 * Run `task` while no other session task runs, in this tab or another. Web Locks
 * only exists on HTTPS and localhost; elsewhere a localStorage lease stands in.
 */
export function withSessionLock<T>(task: () => Promise<T>): Promise<T> {
  const locks = globalThis.navigator?.locks
  if (locks) return locks.request(LOCK_NAME, task) as Promise<T>
  const run = queue.then(() => underLease(task))
  queue = run.catch(() => {})
  return run
}

/** Resolves once no session task is running. */
export async function sessionSettled(): Promise<void> {
  if (globalThis.navigator?.locks) return withSessionLock(async () => {})
  await queue
  while (leaseHolder()) await sleep(POLL_MS)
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

/** When the cookie was last known to be replaced, by any tab. */
export function lastRefreshed(): number {
  try {
    return Number(globalThis.localStorage?.getItem(STORAGE_KEY)) || refreshedAt
  } catch {
    return refreshedAt
  }
}

/** Give another tab's refresh, not yet visible here, a moment to land. */
export async function waitForRefresh(previous: number): Promise<void> {
  const deadline = Date.now() + ROTATION_WAIT_MS
  // Any change counts, so a clock that moves backwards does not matter.
  while (lastRefreshed() === previous && Date.now() < deadline) await sleep(POLL_MS)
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
