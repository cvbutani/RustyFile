import test from 'node:test'
import assert from 'node:assert/strict'
import {
  ALL_ITEMS, DEFAULT_SORT, PAGE_SIZE, appendPage, listingQuery, parseSort, parseView, thumbnailUrl, windowLimit,
} from '../src/lib/listing.ts'
import type { DirListing, FileEntry } from '../src/lib/types.ts'

const entry = (path: string, mime_type: string | null = null, is_dir = false): FileEntry => ({
  name: path.split('/').pop()!, path, is_dir, size: 1, modified: '2026-01-02T03:04:05+00:00', mime_type, extension: null,
})
const listing = (paths: string[], next_cursor: string | null = null): DirListing => ({
  is_dir: true, path: '', items: paths.map((p) => entry(p)), num_dirs: 0, num_files: paths.length,
  total: paths.length, truncated: false, next_cursor,
})

test('a stored sort is used only when both parts are known', () => {
  assert.deepEqual(parseSort('size:desc'), { field: 'size', order: 'desc' })
  for (const bad of [null, '', 'size', 'size:up', 'owner:asc', 'size:desc:x', '{}', '__proto__:asc']) {
    assert.deepEqual(parseSort(bad), DEFAULT_SORT, String(bad))
  }
})

test('a stored view falls back to the list', () => {
  assert.equal(parseView('grid'), 'grid')
  for (const bad of [null, '', 'GRID', 'table']) assert.equal(parseView(bad), 'list')
})

test('the query carries sort, limit and the cursor when there is one', () => {
  const sort = { field: 'modified', order: 'desc' } as const
  assert.equal(listingQuery(sort, 200), 'sort=modified&order=desc&limit=200')
  assert.equal(listingQuery(sort, 5, 'a+b'), 'sort=modified&order=desc&limit=5&cursor=a%2Bb')
})

test('a re-fetch asks for at least everything already loaded', () => {
  const many = Array.from({ length: PAGE_SIZE * 2 }, (_, i) => `f${i}`)
  assert.equal(windowLimit(null), PAGE_SIZE)
  assert.equal(windowLimit(listing(['a'], 'c')), PAGE_SIZE)
  assert.equal(windowLimit(listing(many, 'c')), many.length)
  // A folder that was fully loaded keeps room for what has been added to it.
  assert.equal(windowLimit(listing(many)), many.length + PAGE_SIZE)
  assert.ok(ALL_ITEMS <= 0xffffffff)
})

test('a page is appended without repeating entries that moved between pages', () => {
  const next = { ...listing(['b', 'c'], null), num_files: 3, total: 3 }
  const merged = appendPage(listing(['a', 'b'], 'c1'), next)
  assert.deepEqual(merged.items.map((e) => e.path), ['a', 'b', 'c'])
  assert.equal(merged.next_cursor, null)
  assert.equal(merged.num_files, 3)
})

test('only formats the server can decode get a thumbnail URL', () => {
  assert.equal(
    thumbnailUrl(entry('my pics/a#1.jpg', 'image/jpeg'), 128),
    '/api/thumbs/my%20pics/a%231.jpg?size=128&v=2026-01-02T03%3A04%3A05%2B00%3A00',
  )
  for (const mime of ['image/png', 'image/webp']) assert.ok(thumbnailUrl(entry('a', mime), 300))
  for (const mime of ['image/gif', 'image/svg+xml', 'text/plain', null]) {
    assert.equal(thumbnailUrl(entry('a', mime), 300), null, String(mime))
  }
  assert.equal(thumbnailUrl(entry('d.png', 'image/png', true), 300), null)
  for (const mime of ['video/mp4', 'video/x-matroska']) assert.ok(thumbnailUrl(entry('a', mime), 300))
})
