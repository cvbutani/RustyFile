// Two tabs without Web Locks (plain HTTP on a LAN): separate module instances
// sharing one localStorage.
import test from 'node:test'
import assert from 'node:assert/strict'

const store = new Map<string, string>()
Object.defineProperty(globalThis, 'localStorage', {
  configurable: true,
  value: {
    getItem: (key: string) => store.get(key) ?? null,
    setItem: (key: string, value: string) => void store.set(key, value),
    removeItem: (key: string) => void store.delete(key),
  },
})
Object.defineProperty(globalThis.navigator, 'locks', { configurable: true, value: undefined })

type Session = typeof import('../src/lib/session.ts')
const load = (tab: string): Promise<Session> => import(`../src/lib/session.ts?tab=${tab}`)
const tabA = await load('a')
const tabB = await load('b')

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms))

test('two tabs waking together do not overlap', async () => {
  const log: string[] = []
  const task = (name: string) => async () => {
    log.push(`${name} start`)
    await sleep(150)
    log.push(`${name} end`)
  }
  await Promise.all([tabA.withSessionLock(task('a')), tabB.withSessionLock(task('b'))])

  const first = log[0].split(' ')[0]
  const second = first === 'a' ? 'b' : 'a'
  assert.deepEqual(log, [`${first} start`, `${first} end`, `${second} start`, `${second} end`])
})

test('a tab waits for a refresh running in another tab', async () => {
  let finish = () => {}
  const refresh = tabA.withSessionLock(() => new Promise<void>((resolve) => (finish = resolve)))
  await sleep(100)

  let settled = false
  const waiting = tabB.sessionSettled().then(() => (settled = true))
  await sleep(150)
  assert.equal(settled, false)

  finish()
  await Promise.all([refresh, waiting])
})

test('a lease left by a closed tab expires', async () => {
  store.set('rustyfile:lease', `gone:${Date.now() + 200}`)
  let ran = false
  await tabA.withSessionLock(async () => void (ran = true))
  assert.equal(ran, true)
})
