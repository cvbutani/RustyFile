import test, { mock } from 'node:test'
import assert from 'node:assert/strict'
import './webLocks.ts'
import { api } from '../src/api/client.ts'
import { markRefreshed, startKeepAlive } from '../src/lib/session.ts'

const HOUR = 60 * 60 * 1000
const MINUTE = 60 * 1000

const events: string[] = []
globalThis.window = new EventTarget() as unknown as Window & typeof globalThis
window.addEventListener('rustyfile:auth-expired', () => events.push('expired'))

const macrotask = () => new Promise((resolve) => setImmediate(resolve))

/**
 * The server's session rules: one current key per session, refresh replaces it,
 * and refreshing with a replaced key revokes the whole session.
 */
function fakeServer() {
  const server = { key: 1, cookie: 1, expiresAt: Date.now() + HOUR, revoked: false, etag: '"a"' }
  const ifMatch: (string | undefined)[] = []
  const alive = (key: number) => !server.revoked && key === server.key && Date.now() < server.expiresAt
  const reply = (status: number, body: unknown, headers?: Record<string, string>) =>
    new Response(JSON.stringify(body), { status, headers })

  globalThis.fetch = async (input, init) => {
    const path = String(input)
    const sent = server.cookie // the browser attaches the cookie when the request leaves
    await Promise.resolve()

    if (path === '/api/auth/refresh') {
      if (!alive(sent)) {
        server.revoked = true
        return reply(401, { error: 'Session already rotated or revoked' })
      }
      server.key += 1
      server.expiresAt = Date.now() + HOUR
      await macrotask() // Set-Cookie still on the way
      server.cookie = server.key
      return reply(200, { user: { id: 1 } })
    }

    if (!alive(sent)) return reply(401, { error: 'Session expired or revoked' })
    if (init?.method === 'PUT') {
      const header = (init.headers as Record<string, string>)['If-Match']
      ifMatch.push(header)
      if (header && header !== server.etag) return reply(412, { error: 'If-Match does not match' })
      server.etag = '"b"'
      return reply(200, { message: 'saved' }, { ETag: server.etag })
    }
    return reply(200, {})
  }
  return { server, ifMatch, alive }
}

const flush = async () => {
  for (let i = 0; i < 20; i++) await macrotask()
}

test('a save sends If-Match and returns the new ETag', async () => {
  const { ifMatch } = fakeServer()
  assert.equal(await api.saveText('/api/fs/a.txt', 'two', '"a"'), '"b"')
  assert.deepEqual(ifMatch, ['"a"'])
})

test('a stale save is refused', async () => {
  const { server } = fakeServer()
  server.etag = '"changed elsewhere"'
  await assert.rejects(api.saveText('/api/fs/a.txt', 'two', '"a"'), { status: 412 })
  assert.equal(server.etag, '"changed elsewhere"')
})

test('a save without an ETag overwrites', async () => {
  const { server, ifMatch } = fakeServer()
  server.etag = '"changed elsewhere"'
  await api.saveText('/api/fs/a.txt', 'two', null)
  assert.deepEqual(ifMatch, [undefined])
})

test('concurrent refreshes do not trip the reuse detection', async () => {
  const { server } = fakeServer()
  await Promise.all([api.refreshSession(), api.refreshSession()])
  assert.equal(server.revoked, false)
  assert.equal(server.key, 3)
})

test('a request refused while a refresh is in flight is retried, not signed out', async () => {
  const { server } = fakeServer()
  events.length = 0
  const refreshing = api.refreshSession()
  while (server.key === 1) await Promise.resolve() // rotated, new cookie not yet stored

  await api.get('/api/fs')
  await refreshing
  assert.deepEqual(events, [])
})

test('a dead session still signs out', async () => {
  const { server } = fakeServer()
  events.length = 0
  server.revoked = true
  await assert.rejects(api.get('/api/fs'), { status: 401 })
  assert.deepEqual(events, ['expired'])
})

test('the session stays alive past its expiry', async () => {
  mock.timers.enable({ apis: ['setInterval', 'Date'], now: Date.now() })
  const { server, alive } = fakeServer()
  await api.refreshSession()
  let expired = false
  const stop = startKeepAlive(
    () => api.post('/api/auth/refresh'),
    () => (expired = true),
  )

  for (let minute = 0; minute < 5 * 60; minute++) {
    mock.timers.tick(MINUTE)
    await flush()
  }
  stop()

  assert.equal(expired, false)
  assert.equal(alive(server.cookie), true)
  assert.ok(server.key < 25, `refreshed too often: ${server.key}`)
  mock.timers.reset()
})

test('keep-alive reports a session the server has ended', async () => {
  mock.timers.enable({ apis: ['setInterval', 'Date'], now: Date.now() + 100 * HOUR })
  const { server } = fakeServer()
  server.revoked = true
  let expired = false
  const stop = startKeepAlive(
    () => api.post('/api/auth/refresh'),
    () => (expired = true),
  )

  mock.timers.tick(MINUTE)
  await flush()
  stop()

  assert.equal(expired, true)
  mock.timers.reset()
})

test('another tab rotating the cookie does not sign this one out', async () => {
  const { server } = fakeServer()
  events.length = 0
  server.key += 1 // the other tab's refresh, its cookie not yet visible here
  setTimeout(() => {
    server.cookie = server.key
    markRefreshed()
  }, 200)

  await api.get('/api/fs')
  assert.deepEqual(events, [])
})
