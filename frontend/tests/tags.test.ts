import assert from 'node:assert/strict'
import { test } from 'node:test'
import { tagsByPath, withTag, type Tag } from '../src/lib/tags.ts'

const tag = (id: number, name: string): Tag => ({ id, name, color: '#000000', can_edit: false })
const entries = [{ path: 'a' }, { path: 'b' }, { path: 'c' }]
const byPath = tagsByPath(
  [tag(1, 'one'), tag(2, 'two')],
  [
    { path: 'a', is_dir: false, tag_ids: [2, 1] },
    { path: 'b', is_dir: true, tag_ids: [2] },
  ],
)

test('lists the tags of a path in the order of the tag list', () => {
  assert.deepEqual(byPath.get('a')?.map((t) => t.name), ['one', 'two'])
})

test('keeps only the entries with the tag', () => {
  assert.deepEqual(withTag(entries, byPath, 1), [{ path: 'a' }])
  assert.deepEqual(withTag(entries, byPath, 2), [{ path: 'a' }, { path: 'b' }])
  assert.deepEqual(withTag(entries, byPath, 3), [])
  assert.equal(withTag(entries, byPath, null), entries)
})
