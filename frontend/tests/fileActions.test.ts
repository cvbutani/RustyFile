import test from 'node:test'
import assert from 'node:assert/strict'
import { actionLabel, applicableActions, resolveSelection, type FileAction } from '../src/lib/fileActions.ts'
import { menuPosition } from '../src/lib/menuPosition.ts'
import type { FileEntry } from '../src/lib/types.ts'

const entry = (path: string, is_dir = false): FileEntry => ({
  name: path, path, is_dir, size: 1, modified: '', mime_type: null, extension: null,
})
const icon = () => null
const actions: FileAction[] = [
  { id: 'files-only', label: 'Versions', icon, appliesTo: (es) => es.every((e) => !e.is_dir) },
  { id: 'bulk', label: (es) => `Move ${es.length}`, icon, bulk: true },
]
const ids = (list: FileAction[]) => list.map((a) => a.id)

test('actions are filtered by entry and by bulk support', () => {
  assert.deepEqual(ids(applicableActions(actions, [entry('a')])), ['files-only', 'bulk'])
  assert.deepEqual(ids(applicableActions(actions, [entry('d', true)])), ['bulk'])
  assert.deepEqual(ids(applicableActions(actions, [entry('a'), entry('b')], true)), ['bulk'])
  assert.deepEqual(applicableActions(actions, []), [])
  assert.deepEqual(applicableActions([], [entry('a')]), [])
})

test('labels may depend on the entries', () => {
  assert.equal(actionLabel(actions[0], [entry('a')]), 'Versions')
  assert.equal(actionLabel(actions[1], [entry('a'), entry('b')]), 'Move 2')
})

test('a selection resolves only when every path is loaded', () => {
  const items = [entry('a'), entry('b')]
  assert.deepEqual(resolveSelection(new Set(['b']), items), [items[1]])
  assert.equal(resolveSelection(new Set(['b', 'elsewhere/c']), items), null)
})

test('menu opens below, flips above, and stays on screen', () => {
  const menu = { width: 200, height: 100 }
  const viewport = { width: 800, height: 600 }
  assert.deepEqual(menuPosition({ top: 100, bottom: 140, right: 700 }, menu, viewport), { top: 144, left: 500 })
  assert.deepEqual(menuPosition({ top: 540, bottom: 580, right: 700 }, menu, viewport), { top: 436, left: 500 })
  assert.deepEqual(menuPosition({ top: 10, bottom: 50, right: 90 }, menu, viewport), { top: 54, left: 8 })
  assert.deepEqual(menuPosition({ top: 50, bottom: 90, right: 900 }, menu, { width: 800, height: 150 }), { top: 42, left: 592 })
})
