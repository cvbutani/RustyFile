import test from 'node:test'
import assert from 'node:assert/strict'
import { copyBlocker, joinPath, moveBlocker, parentPath, transferEntries, validateName } from '../src/lib/move.ts'
import { chunkPaths, MAY_BE_RUNNING, runBulk, succeeded } from '../src/lib/bulkOps.ts'
import type { FileEntry } from '../src/lib/types.ts'

const entry = (path: string, is_dir = false): FileEntry => ({
  name: path.split('/').pop()!, path, is_dir, size: 1, modified: '', mime_type: null, extension: null,
})
const httpError = (status: number, message: string) => Object.assign(new Error(message), { status })

test('names that are not a single usable path segment are rejected', () => {
  for (const bad of ['', '   ', '.', '..', 'a/b', 'a\\b', 'a\0b', 'a\nb', 'x'.repeat(256), 'é'.repeat(128)]) {
    assert.equal(typeof validateName(bad), 'string', JSON.stringify(bad))
  }
  for (const good of ['a', '.env', 'My File (2).txt', '...a', 'x'.repeat(255)]) {
    assert.equal(validateName(good), null, good)
  }
})

test('paths split and join at the root and below it', () => {
  assert.equal(parentPath('a'), '')
  assert.equal(parentPath('a/b/c'), 'a/b')
  assert.equal(joinPath('', 'a'), 'a')
  assert.equal(joinPath('a/b', 'c'), 'a/b/c')
})

test('a folder cannot be moved into itself, its children or where it already is', () => {
  const dir = [entry('a/b', true)]
  assert.match(moveBlocker(dir, 'a/b')!, /itself/)
  assert.match(moveBlocker(dir, 'a/b/c')!, /itself/)
  assert.match(moveBlocker(dir, 'a')!, /already/i)
  assert.equal(moveBlocker(dir, ''), null)
  assert.equal(moveBlocker(dir, 'a/bc'), null)
  // A file path is not a container.
  assert.equal(moveBlocker([entry('f')], 'f2'), null)
  assert.match(moveBlocker([entry('x'), entry('y')], '')!, /already/i)
  assert.equal(moveBlocker([entry('x'), entry('d/y')], ''), null)
})

test('a folder cannot be copied into itself, but can be copied next to itself', () => {
  const dir = [entry('a/b', true)]
  assert.match(copyBlocker(dir, 'a/b/c')!, /itself/)
  assert.equal(copyBlocker(dir, 'a'), null)
})

test('a transfer separates done, conflicts and failures', async () => {
  const result = await transferEntries([entry('a'), entry('b'), entry('c'), entry('d')], async (paths) => [
    { path: paths[0], status: 409 },
    { path: paths[1], status: 403, error: 'Nope' },
    { path: paths[2], status: 200 },
    { path: paths[3], status: 201 },
  ])
  assert.deepEqual(result.done.map((e) => e.path), ['c', 'd'])
  assert.deepEqual(result.conflicts.map((e) => e.path), ['a'])
  assert.deepEqual(result.failed.map((f) => [f.entry.path, f.reason]), [['b', 'Nope']])
})

test('selections over the server limits are split', () => {
  const many = Array.from({ length: 2001 }, (_, i) => `f${i}`)
  assert.deepEqual(chunkPaths(many).map((c) => c.length), [1000, 1000, 1])
  assert.deepEqual(chunkPaths(many).flat(), many)
  assert.deepEqual(chunkPaths(['x'.repeat(600_000), 'y'.repeat(600_000)]).map((c) => c.length), [1, 1])
  assert.deepEqual(chunkPaths([]), [])
})

test('a request that fails as a whole fails only its own paths', async () => {
  const paths = Array.from({ length: 1001 }, (_, i) => `f${i}`)
  const results = await runBulk(paths, async (chunk) => {
    if (chunk.length === 1000) throw httpError(500, 'Broken')
    return { results: chunk.map((path) => ({ path, status: 200 })) }
  })
  assert.equal(results.length, 1001)
  assert.deepEqual([results[0].status, results[0].error, results[1000].status], [500, 'Broken', 200])
})

test('a timeout or network error stops the rest, as the outcome is unknown', async () => {
  const paths = Array.from({ length: 2001 }, (_, i) => `f${i}`)
  for (const error of [httpError(408, 'Request Timeout'), new TypeError('Failed to fetch')]) {
    let sent = 0
    const results = await runBulk(paths, async () => {
      sent += 1
      throw error
    })
    assert.equal(sent, 1)
    assert.equal(results.length, 2001)
    assert.equal(results[0].error, MAY_BE_RUNNING)
    assert.match(results[2000].error!, /not sent/i)
    assert.equal(results.some(succeeded), false)
  }
})
