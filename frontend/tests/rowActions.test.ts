import test from 'node:test'
import assert from 'node:assert/strict'
import { downloadHref, rowMenuActions } from '../src/lib/rowActions.ts'
import { hasUnfinishedUploads } from '../src/lib/upload.ts'
import type { FileEntry } from '../src/lib/types.ts'

const entry = (path: string, is_dir = false): FileEntry => ({
  name: path, path, is_dir, size: 1, modified: '', mime_type: null, extension: null,
})
const icon = () => null
const icons = { select: icon, download: icon, delete: icon }

test('a file downloads directly, a folder as ZIP', () => {
  assert.equal(downloadHref(entry('a b/c#.txt')), '/api/fs/download/a%20b/c%23.txt')
  assert.equal(downloadHref(entry('a b', true)), '/api/archive/download?path=a%20b')
})

test('the row menu offers select, download and delete for that entry', () => {
  const calls: string[] = []
  const actions = rowMenuActions(entry('d/f'), icons, {
    select: (path) => calls.push(`select ${path}`),
    download: (href) => calls.push(`download ${href}`),
    delete: (path) => calls.push(`delete ${path}`),
  })
  assert.deepEqual(actions.map((a) => a.label), ['Select', 'Download', 'Delete'])
  assert.deepEqual(actions.map((a) => !!a.danger), [false, false, true])
  const ctx = {} as never
  actions.forEach((a) => a.run?.([entry('d/f')], ctx))
  assert.deepEqual(calls, ['select d/f', 'download /api/fs/download/d/f', 'delete d/f'])
})

test('a view without selection offers no Select; a folder download says ZIP', () => {
  const actions = rowMenuActions(entry('d', true), icons, { download: () => {}, delete: () => {} })
  assert.deepEqual(actions.map((a) => a.label), ['Download as ZIP', 'Delete'])
})

test('uploads not yet finished hold the page', () => {
  for (const status of ['queued', 'uploading', 'paused', 'conflict'] as const) {
    assert.equal(hasUnfinishedUploads([{ status: 'complete' }, { status }], false), true, status)
  }
  assert.equal(hasUnfinishedUploads([{ status: 'complete' }, { status: 'error' }, { status: 'skipped' }], false), false)
  assert.equal(hasUnfinishedUploads([], false), false)
  assert.equal(hasUnfinishedUploads([], true), true)
})
