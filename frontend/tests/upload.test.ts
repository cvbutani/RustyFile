import test from 'node:test'
import assert from 'node:assert/strict'
import tus from 'tus-js-client'
import { droppedFiles, progressPercent, startOrResume, uploadOptions } from '../src/lib/upload.ts'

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
  const state = { offset: 0, length: 0, hold: false }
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

test('dropped folders are not uploaded as empty files', () => {
  const file = new File(['x'], 'a.txt')
  const folder = new File([], 'photos')
  const item = (f: File, isDirectory: boolean) => ({
    kind: 'file',
    webkitGetAsEntry: () => ({ isDirectory }),
    getAsFile: () => f,
  })

  assert.deepEqual(
    droppedFiles({ files: [file, folder], items: [item(file, false), item(folder, true)] }),
    [file],
  )
  assert.deepEqual(droppedFiles({ files: [file] }), [file])
})
