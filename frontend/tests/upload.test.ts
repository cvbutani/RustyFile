import test from 'node:test'
import assert from 'node:assert/strict'
import './webLocks.ts'
import tus from 'tus-js-client'
import { withSessionLock } from '../src/lib/session.ts'
import { isNameConflict, progressPercent, startOrResume, uploadOptions } from '../src/lib/upload.ts'

test('destination is the current folder, not the file path', () => {
  assert.deepEqual(uploadOptions('docs/sub', 'a.txt').metadata, {
    filename: 'a.txt',
    destination: 'docs/sub',
  })
})

test('destination is empty at the root', () => {
  assert.equal(uploadOptions('', 'a.txt').metadata.destination, '')
})

/** Fake TUS server behind tus-js-client's HTTP stack. `hold` leaves a PATCH unanswered. */
function fakeServer() {
  const log: string[] = []
  // `refuse` answers that many PATCHes with `refuseStatus`.
  const state = { offset: 0, length: 0, hold: false, refuse: 0, refuseStatus: 401 }
  const httpStack = {
    getName: () => 'fake',
    createRequest(method: string, url: string) {
      const headers: Record<string, string> = {}
      return {
        getMethod: () => method,
        getURL: () => url,
        setHeader: (name: string, value: string) => {
          headers[name] = value
        },
        getHeader: (name: string) => headers[name],
        setProgressHandler: () => {},
        getUnderlyingObject: () => null,
        abort: () => Promise.resolve(),
        send(body?: { length: number } | null) {
          log.push(method === 'PATCH' ? `PATCH ${headers['Upload-Offset']}` : method)
          const reply = (status: number, out: Record<string, string>) =>
            Promise.resolve({
              getStatus: () => status,
              getHeader: (name: string) => out[name],
              getBody: () => '',
              getUnderlyingObject: () => null,
            })
          if (method === 'POST') {
            state.length = Number(headers['Upload-Length'])
            return reply(201, { Location: '/api/tus/1' })
          }
          if (method === 'HEAD') {
            return reply(200, {
              'Upload-Offset': String(state.offset),
              'Upload-Length': String(state.length),
            })
          }
          if (state.refuse > 0) {
            state.refuse--
            return reply(state.refuseStatus, {})
          }
          if (state.hold && state.offset > 0) return new Promise<never>(() => {})
          state.offset += body?.length ?? 0
          return reply(204, { 'Upload-Offset': String(state.offset) })
        },
      }
    },
  }
  return { log, state, httpStack }
}

const settle = () => new Promise((resolve) => setTimeout(resolve, 20))

function makeUpload(bytes: number, server: ReturnType<typeof fakeServer>, done: () => void) {
  return new tus.Upload(Buffer.alloc(bytes), {
    ...uploadOptions('', 'a.bin'),
    endpoint: 'http://drive.test/api/tus',
    chunkSize: 4,
    httpStack: server.httpStack,
    onSuccess: done,
    // Required: without it tus rethrows, catches its own throw and retries it.
    onError: () => {},
  })
}

test('resume continues from the server offset instead of creating a new upload', async () => {
  const server = fakeServer()
  server.state.hold = true
  let done = false
  const create = () => makeUpload(10, server, () => (done = true))

  const first = startOrResume(null, create)
  await settle()
  await first.abort()

  server.state.hold = false
  server.log.length = 0
  const second = startOrResume(first, create)
  await settle()

  assert.equal(second, first)
  assert.deepEqual(server.log, ['HEAD', 'PATCH 4', 'PATCH 8'])
  assert.equal(done, true)
})

test('an empty file succeeds on creation without any PATCH', async () => {
  const server = fakeServer()
  let done = false
  startOrResume(null, () => makeUpload(0, server, () => (done = true)))
  await settle()

  assert.deepEqual(server.log, ['POST'])
  assert.equal(done, true)
})

test('progress of an empty file is 100, not NaN', () => {
  assert.equal(progressPercent(0, 0), 100)
  assert.equal(progressPercent(1, 4), 25)
})

test('a chunk refused with 401 is retried from the server offset', async () => {
  const server = fakeServer()
  server.state.refuse = 1
  let done = false
  startOrResume(null, () => makeUpload(10, server, () => (done = true)))
  await settle()

  assert.deepEqual(server.log, ['POST', 'PATCH 0', 'HEAD', 'PATCH 0', 'PATCH 4', 'PATCH 8'])
  assert.equal(done, true)
})

test('no request leaves while a session refresh is in flight', async () => {
  const server = fakeServer()
  let finishRefresh = () => {}
  const refresh = withSessionLock(() => new Promise<void>((resolve) => (finishRefresh = resolve)))
  let done = false
  startOrResume(null, () => makeUpload(4, server, () => (done = true)))
  await settle()
  assert.deepEqual(server.log, [])

  finishRefresh()
  await refresh
  await settle()
  assert.equal(done, true)
})

test('other statuses keep the tus default retry rule', () => {
  const { onShouldRetry } = uploadOptions('', 'a.bin')
  const error = (status: number) =>
    ({ originalResponse: { getStatus: () => status } }) as unknown as tus.DetailedError
  for (const status of [400, 403, 404, 409, 413, 423, 460, 500, 503]) {
    assert.equal(
      onShouldRetry(error(status)),
      tus.defaultOptions.onShouldRetry!(error(status), 0, {} as tus.UploadOptions),
      String(status),
    )
  }
  assert.equal(onShouldRetry(error(401)), true)
})

test('the conflict mode travels as upload metadata', () => {
  assert.deepEqual(uploadOptions('docs', 'a.txt', 'fail').metadata, {
    filename: 'a.txt',
    destination: 'docs',
    conflict: 'fail',
  })
})

test('a taken name is a conflict and is not retried; an offset mismatch is', () => {
  const error = (method: string, body: string) =>
    ({
      originalRequest: { getMethod: () => method },
      originalResponse: { getStatus: () => 409, getBody: () => body },
    }) as unknown as tus.DetailedError
  const taken = '{"error":"A file with that name already exists"}'
  const { onShouldRetry } = uploadOptions('', 'a.bin', 'fail')
  for (const e of [error('POST', taken), error('PATCH', taken)]) {
    assert.equal(isNameConflict(e), true)
    assert.equal(onShouldRetry(e), false)
  }
  const offset = error('PATCH', '{"error":"Upload offset mismatch"}')
  assert.equal(isNameConflict(offset), false)
  assert.equal(onShouldRetry(offset), true)
})
