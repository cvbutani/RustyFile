import test from 'node:test'
import assert from 'node:assert/strict'
import { restoreEntries, sortResults, type TrashResult } from '../src/lib/trashBulk.ts'

const ids = (count: number) => Array.from({ length: count }, (_, i) => i + 1)

test('restores in requests of at most 1000 ids, keeping request order', async () => {
  const sizes: number[] = []
  const results = await restoreEntries(
    async (body) => {
      sizes.push(body.ids.length)
      assert.equal(body.rename, true)
      return { results: body.ids.map((id) => ({ id, status: 200 })) }
    },
    ids(2500),
    true,
  )
  assert.deepEqual(sizes, [1000, 1000, 500])
  assert.deepEqual(results.map((r) => r.id), ids(2500))
})

test('a failed request keeps what earlier ones did and fails the rest', async () => {
  let calls = 0
  const results = await restoreEntries(
    async (body) => {
      if (++calls > 1) throw new Error('Request Timeout')
      return { results: body.ids.map((id) => ({ id, status: 200 })) }
    },
    ids(2500),
    false,
  )
  assert.equal(calls, 2)
  assert.equal(results.length, 2500)
  assert.equal(results[999].status, 200)
  assert.deepEqual(results[1000], { id: 1001, status: 0, error: 'Request Timeout' })
})

test('sorts results into what left the trash and what did not', () => {
  const results: TrashResult[] = [
    { id: 1, status: 200, path: 'a' },
    { id: 2, status: 404, error: 'Trash entry not found' },
    { id: 3, status: 409, error: "'c' already exists" },
    { id: 4, status: 500, error: 'Internal server error' },
  ]
  const sorted = sortResults(results)
  assert.deepEqual(sorted.done, [1])
  assert.deepEqual(sorted.gone, [2])
  assert.deepEqual(sorted.conflicts, [3])
  assert.deepEqual(sorted.failed, [results[3]])
})
