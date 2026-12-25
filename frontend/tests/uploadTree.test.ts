import test from 'node:test'
import assert from 'node:assert/strict'
import {
  conflictAction,
  createFolders,
  droppedTree,
  folderLevels,
  joinPath,
  treeFromFiles,
  visibleUploads,
} from '../src/lib/uploadTree.ts'

const fileEntry = (file: File) => ({
  isDirectory: false,
  name: file.name,
  file: (ok: (f: File) => void) => ok(file),
})

/** readEntries hands out at most 100 entries per call, then an empty batch. */
const dirEntry = (name: string, children: unknown[]) => ({
  isDirectory: true,
  name,
  createReader: () => {
    let at = 0
    return {
      readEntries: (ok: (e: unknown[]) => void) => ok(children.slice(at, (at += 100))),
    }
  },
})

const drop = (entries: unknown[]) => ({
  files: [],
  items: entries.map((entry) => ({
    kind: 'file',
    webkitGetAsEntry: () => entry,
    getAsFile: () => null,
  })),
})

test('a dropped tree keeps its structure and its empty folders', async () => {
  const a = new File(['x'], 'a.txt')
  const b = new File(['y'], 'b.txt')
  const tree = await droppedTree(
    drop([fileEntry(a), dirEntry('photos', [dirEntry('empty', []), fileEntry(b)])]) as never,
  )

  assert.deepEqual(tree.files, [{ file: a, dir: '' }, { file: b, dir: 'photos' }])
  assert.deepEqual(tree.dirs.sort(), ['photos', 'photos/empty'])
  assert.equal(tree.unreadable, 0)
})

test('readEntries is read until it returns an empty batch', async () => {
  const many = Array.from({ length: 250 }, (_, i) => fileEntry(new File([], `${i}`)))
  const tree = await droppedTree(drop([dirEntry('big', many)]) as never)
  assert.equal(tree.files.length, 250)
})

test('an unreadable file is counted and the rest still upload', async () => {
  const bad = { isDirectory: false, name: 'x', file: (_: unknown, fail: (e: Error) => void) => fail(new Error('no')) }
  const tree = await droppedTree(drop([bad, fileEntry(new File([], 'ok'))]) as never)
  assert.equal(tree.files.length, 1)
  assert.equal(tree.unreadable, 1)
})

test('entries are taken while the drop event is still alive', () => {
  let alive = true
  const file = new File([], 'a')
  const data = {
    files: [],
    items: [{ kind: 'file', webkitGetAsEntry: () => (alive ? fileEntry(file) : null), getAsFile: () => null }],
  }
  const pending = droppedTree(data as never)
  alive = false
  return pending.then((tree) => assert.equal(tree.files.length, 1))
})

test('without the entry API the plain files are used', async () => {
  const file = new File([], 'a')
  const tree = await droppedTree({ files: [file] })
  assert.deepEqual(tree.files, [{ file, dir: '' }])
})

test('the folder picker structure comes from webkitRelativePath', () => {
  const file = new File([], 'a.txt')
  Object.defineProperty(file, 'webkitRelativePath', { value: 'top/sub/a.txt' })
  const tree = treeFromFiles([file])
  assert.deepEqual(tree.files, [{ file, dir: 'top/sub' }])
  assert.deepEqual(tree.dirs, ['top/sub'])
})

test('paths join without stray slashes at the root', () => {
  assert.equal(joinPath('', 'a'), 'a')
  assert.equal(joinPath('a', ''), 'a')
  assert.equal(joinPath('a', 'b'), 'a/b')
})

test('folders are grouped parents first, ancestors included', () => {
  assert.deepEqual(folderLevels(['b/c/d', 'a', 'b']), [['a', 'b'], ['b/c'], ['b/c/d']])
})

test('folders are created level by level with bounded concurrency', async () => {
  let running = 0
  let peak = 0
  const made: string[] = []
  const failed = await createFolders(
    ['p/a', 'p/b', 'p/c', 'p/d', 'p/e/f'],
    async (path) => {
      peak = Math.max(peak, ++running)
      await new Promise((r) => setTimeout(r, 1))
      running--
      if (path === 'p/b') throw new Error('nope')
      made.push(path)
    },
    2,
  )
  assert.equal(peak, 2)
  assert.deepEqual(failed, ['p/b'])
  assert.equal(made[0], 'p')
  assert.equal(made.at(-1), 'p/e/f')
})

test('what a name conflict does', () => {
  // No answer yet for the batch: ask.
  assert.equal(conflictAction(null, 'fail'), 'ask')
  // Skip all.
  assert.equal(conflictAction('fail', 'fail'), 'skip')
  // The upload left before "replace all" was chosen: send it again.
  assert.equal(conflictAction('replace', 'fail'), 'retry')
  // The chosen mode was already sent: never loop.
  assert.equal(conflictAction('rename', 'rename'), 'error')
  // A single answer (not for all) that still conflicts is an error too.
  assert.equal(conflictAction(null, 'replace'), 'error')
})

test('a long list shows what needs attention first', () => {
  const items = ['complete', 'queued', 'uploading', 'error', 'conflict'].map((status) => ({ status }))
  assert.deepEqual(
    visibleUploads(items as never, 3).map((i) => i.status),
    ['conflict', 'error', 'uploading'],
  )
})
