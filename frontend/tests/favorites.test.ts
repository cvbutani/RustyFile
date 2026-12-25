import test from 'node:test'
import assert from 'node:assert/strict'
import { lookupEntries, mapLimit, topmost, type FsAnswer } from '../src/lib/entryLookup.ts'
import { createFavoritesStore } from '../src/lib/favoritesStore.ts'
import { latestOnly } from '../src/lib/latest.ts'
import type { FileEntry } from '../src/lib/types.ts'

const entry = (path: string, is_dir = false): FileEntry => ({
  name: path.split('/').pop()!, path, is_dir, size: 1, modified: '', mime_type: null, extension: null,
})
const httpError = (status: number) => Object.assign(new Error(`HTTP ${status}`), { status })
const tick = () => new Promise((resolve) => setImmediate(resolve))

function deferred<T>() {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((r) => (resolve = r))
  return { promise, resolve }
}

test('mapLimit bounds concurrency and keeps result order', async () => {
  let running = 0
  let peak = 0
  const results = await mapLimit([1, 2, 3, 4, 5], 2, async (n) => {
    peak = Math.max(peak, ++running)
    await tick()
    running--
    if (n === 3) throw new Error('no')
    return n
  })
  assert.equal(peak, 2)
  assert.deepEqual(
    results.map((r) => (r.status === 'fulfilled' ? r.value : 'x')),
    [1, 2, 'x', 4, 5],
  )
})

test('entries come from one request per parent; missing and failed differ', async () => {
  const asked: string[] = []
  const answers: Record<string, FsAnswer> = {
    '': { items: [entry('a', true), entry('b')] },
    a: { items: [entry('a/c')] },
    f: entry('f'),
  }
  const { found, failed } = await lookupEntries(
    ['a', 'b', 'gone', 'a/c', 'f/child', 'deleted/x', 'broken/y'],
    async (path) => {
      asked.push(path)
      if (path === 'broken') throw httpError(500)
      if (!(path in answers)) throw httpError(404)
      return answers[path]
    },
  )
  assert.deepEqual(asked.sort(), ['', 'a', 'broken', 'deleted', 'f'])
  assert.deepEqual([...found.keys()].sort(), ['a', 'a/c', 'b'])
  assert.deepEqual([...failed], ['broken/y'])
})

test('paths past a truncated listing are asked for directly', async () => {
  const { found } = await lookupEntries(['d/file', 'd/dir', 'd/gone'], async (path) => {
    if (path === 'd') return { items: [], truncated: true }
    if (path === 'd/file') return entry('d/file')
    if (path === 'd/dir') return { items: [] }
    throw httpError(404)
  })
  assert.deepEqual([...found.keys()].sort(), ['d/dir', 'd/file'])
  assert.equal(found.get('d/dir')?.is_dir, true)
  assert.equal(found.get('d/dir')?.name, 'dir')
})

test('topmost drops paths inside other listed paths', () => {
  assert.deepEqual(topmost(['a/b', 'a', 'ab', 'c/d']), ['a', 'ab', 'c/d'])
})

test('a fetch that predates a change does not undo it', async () => {
  const lists = [deferred<string[]>(), deferred<string[]>()]
  const saved = deferred<void>()
  let fetches = 0
  const store = createFavoritesStore({
    list: () => (fetches++ === 0 ? Promise.resolve(['a']) : lists[fetches - 2].promise),
    add: () => saved.promise,
    remove: () => Promise.resolve(),
  })
  store.ensure('session')
  store.ensure('session')
  await tick()
  assert.equal(fetches, 1)

  const stale = store.revalidate()
  const change = store.set('b', true)
  assert.deepEqual(store.getSnapshot().paths, ['b', 'a'])
  lists[0].resolve(['a'])
  await stale
  assert.deepEqual(store.getSnapshot().paths, ['b', 'a'])

  saved.resolve()
  await change
  lists[1].resolve(['b', 'a'])
  await tick()
  assert.deepEqual(store.getSnapshot().paths, ['b', 'a'])
})

test('a failed change is rolled back, and a new session starts empty', async () => {
  let online = true
  const store = createFavoritesStore({
    list: () => (online ? Promise.resolve(['a']) : Promise.reject(new Error('offline'))),
    add: () => Promise.reject(new Error('offline')),
    remove: () => Promise.reject(new Error('offline')),
  })
  store.ensure('first')
  await tick()
  online = false
  await assert.rejects(store.set('a', false), /offline/)
  await assert.rejects(store.set('b', true), /offline/)
  assert.deepEqual(store.getSnapshot().paths, ['a'])

  store.ensure('second')
  assert.equal(store.getSnapshot().paths, null)
  await tick()
  assert.equal(store.getSnapshot().error, 'offline')
})

test('an unchanged list keeps its identity', async () => {
  const store = createFavoritesStore({
    list: () => Promise.resolve(['a', 'b']),
    add: () => Promise.resolve(),
    remove: () => Promise.resolve(),
  })
  store.ensure('session')
  await tick()
  const before = store.getSnapshot()
  await store.revalidate()
  assert.equal(store.getSnapshot(), before)
})

test('changes to one path are sent one at a time, in order', async () => {
  const added = deferred<void>()
  const sent: string[] = []
  const store = createFavoritesStore({
    list: () => Promise.resolve([]),
    add: (path) => {
      sent.push(`add ${path}`)
      return added.promise
    },
    remove: async (path) => {
      sent.push(`remove ${path}`)
    },
  })
  store.ensure('session')
  await tick()
  const star = store.set('a', true)
  const unstar = store.set('a', false)
  const other = store.set('b', false)
  await tick()
  assert.deepEqual(sent, ['add a', 'remove b'])
  added.resolve()
  await Promise.all([star, unstar, other])
  assert.deepEqual(sent, ['add a', 'remove b', 'remove a'])
})

test('two failed changes to one path restore what the server has', async () => {
  let online = true
  const offline = () => Promise.reject(new Error('offline'))
  const store = createFavoritesStore({
    list: () => (online ? Promise.resolve([]) : offline()),
    add: offline,
    remove: offline,
  })
  store.ensure('session')
  await tick()
  online = false
  const results = await Promise.allSettled([store.set('a', true), store.set('a', false)])
  assert.deepEqual(results.map((r) => r.status), ['rejected', 'rejected'])
  assert.deepEqual(store.getSnapshot().paths, [])
})

test('only the latest load is applied', async () => {
  const run = latestOnly()
  const first = deferred<string>()
  const applied: string[] = []
  const failures: unknown[] = []
  const slow = run(first.promise, (v) => applied.push(v), (e) => failures.push(e))
  await run(Promise.resolve('new'), (v) => applied.push(v), (e) => failures.push(e))
  first.resolve('old')
  await slow
  await run(Promise.reject('down'), (v) => applied.push(v as string), (e) => failures.push(e))
  assert.deepEqual(applied, ['new'])
  assert.deepEqual(failures, ['down'])
})
