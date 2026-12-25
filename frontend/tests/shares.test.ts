import test from 'node:test'
import assert from 'node:assert/strict'
import { parseLimit, previewKind, publicShareUrl, shareState, type Share } from '../src/lib/shares.ts'

test('public URLs carry only what is set, encoded', () => {
  assert.equal(publicShareUrl('abc', ''), '/api/public/shares/abc')
  assert.equal(
    publicShareUrl('abc', 'download', { grant: '1.f', path: 'a b/c&d', inline: true }),
    '/api/public/shares/abc/download?grant=1.f&path=a+b%2Fc%26d&inline=true',
  )
  assert.equal(publicShareUrl('a/../b', 'files'), '/api/public/shares/a%2F..%2Fb/files')
})

test('a download limit is empty or a positive whole number', () => {
  assert.equal(parseLimit(' '), null)
  assert.equal(parseLimit('3'), 3)
  for (const bad of ['0', '-1', '1.5', 'x']) assert.equal(parseLimit(bad), undefined, bad)
})

test('only types that run nothing are previewed', () => {
  assert.equal(previewKind('a.PNG'), 'image')
  assert.equal(previewKind('notes.txt'), 'document')
  assert.equal(previewKind('page.html'), null)
  assert.equal(previewKind('drawing.svg'), null)
})

test('a link that does not open says why', () => {
  const share = { active: false, expires_at: null, max_downloads: null, download_count: 0 } as Share
  assert.equal(shareState({ ...share, active: true }, 10), 'Active')
  assert.equal(shareState({ ...share, expires_at: 5 }, 10), 'Expired')
  assert.equal(shareState({ ...share, max_downloads: 2, download_count: 2 }, 10), 'Used up')
  assert.equal(shareState(share, 10), 'Not available')
})
