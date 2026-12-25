import test from 'node:test'
import assert from 'node:assert/strict'
import { buildTusMetadata } from '../src/lib/tus.ts'

test('root uploads send filename only', () => {
  const metadata = buildTusMetadata('', 'notes.txt')
  assert.deepEqual(metadata, { filename: 'notes.txt' })
  assert.equal('destination' in metadata, false)
})

test('nested uploads send the containing directory, not the full file path', () => {
  const metadata = buildTusMetadata('Field Notes', 'notes.txt')
  assert.deepEqual(metadata, {
    filename: 'notes.txt',
    destination: 'Field Notes',
  })
  assert.equal(metadata.destination, 'Field Notes')
})
