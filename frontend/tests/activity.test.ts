import assert from 'node:assert/strict'
import { test } from 'node:test'
import { clientLabel, describeActivity, type ActivityEntry } from '../src/lib/activity.ts'

const entry = (action: string, path: string | null, dest_path: string | null = null): ActivityEntry => ({
  id: 1,
  ts: 0,
  username: 'bob',
  action,
  path,
  dest_path,
  client: 'web',
})

test('names the file and where it went', () => {
  assert.equal(describeActivity(entry('upload', 'a.txt')), 'uploaded a.txt')
  assert.equal(describeActivity(entry('move', 'a.txt', 'Shared/a.txt')), 'moved a.txt to Shared/a.txt')
  assert.equal(describeActivity(entry('sign_in', null)), 'signed in')
})

test('says when an end is not for the reader to see', () => {
  assert.equal(
    describeActivity(entry('move', null, 'Shared/a.txt')),
    'moved something private to Shared/a.txt',
  )
  assert.equal(describeActivity(entry('copy', 'Shared/a', null)), 'copied Shared/a to a private folder')
})

test('passes unknown values through', () => {
  assert.equal(describeActivity(entry('frobnicate', 'a')), 'frobnicate a')
  assert.equal(clientLabel('webdav'), 'WebDAV')
  assert.equal(clientLabel('cli'), 'cli')
})
