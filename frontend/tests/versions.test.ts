import test from 'node:test'
import assert from 'node:assert/strict'
import { versionDownloadUrl, versionListUrl, versionRestoreUrl } from '../src/lib/versions.ts'

test('the listed path is encoded as a single query value', () => {
  const path = 'a b/c&d=#?%+é.txt'
  const url = new URL(versionListUrl(path), 'http://localhost')
  assert.equal(url.pathname, '/api/versions')
  assert.equal(url.searchParams.get('path'), path)
  assert.equal(url.hash, '')
})

test('version URLs are addressed by id', () => {
  assert.equal(versionDownloadUrl(7), '/api/versions/7/download')
  assert.equal(versionRestoreUrl(7), '/api/versions/7/restore')
})
