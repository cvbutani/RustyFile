import test from 'node:test'
import assert from 'node:assert/strict'
import { joinPath, moveBlocker, moveEntries, parentPath, validateName } from '../src/lib/move.ts'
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

test('a multi-move carries on past failures and separates conflicts', async () => {
  const calls: [string, string, boolean][] = []
  const result = await moveEntries(
    [entry('a'), entry('b'), entry('c'), entry('dest/d')],
    'dest',
    async (from, to, overwrite) => {
      calls.push([from, to, overwrite])
      if (from === 'a') throw httpError(409, 'Destination already exists')
      if (from === 'b') throw httpError(403, 'Nope')
    },
  )
  // `dest/d` is already there, so it is not sent at all.
  assert.deepEqual(calls, [['a', 'dest/a', false], ['b', 'dest/b', false], ['c', 'dest/c', false]])
  assert.deepEqual(result.moved.map((e) => e.path), ['c'])
  assert.deepEqual(result.conflicts.map((e) => e.path), ['a'])
  assert.deepEqual(result.failed.map((f) => [f.entry.path, f.reason]), [['b', 'Nope']])
})

test('overwrite is only sent when asked for', async () => {
  const flags: boolean[] = []
  await moveEntries([entry('a')], 'd', async (_f, _t, overwrite) => void flags.push(overwrite), true)
  assert.deepEqual(flags, [true])
})
