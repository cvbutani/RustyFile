import test from 'node:test'
import assert from 'node:assert/strict'
import { createSaver, editableText } from '../src/lib/editorText.ts'

test('a file the server sent no content for is not editable', () => {
  assert.equal(editableText({}), null)
})

test('an empty file is editable', () => {
  assert.equal(editableText({ content: '' }), '')
  assert.equal(editableText({ content: 'a' }), 'a')
})

/** A save whose request is answered by hand. */
function pendingSave() {
  const log: string[] = []
  const saver = createSaver((saving) => log.push(saving ? 'saving' : 'idle'))
  const start = (name: string) => {
    let answer = () => {}
    let refuse = () => {}
    const request = new Promise<string>((resolve, reject) => {
      answer = () => resolve(name)
      refuse = () => reject(new Error(name))
    })
    const done = saver.save(
      () => request,
      (result) => log.push(`saved ${result}`),
      (error) => log.push(`failed ${(error as Error).message}`),
    )
    return { answer, refuse, done }
  }
  return { log, saver, start }
}

test('a save reports its result', async () => {
  const { log, start } = pendingSave()
  const a = start('a')
  a.answer()
  await a.done
  assert.deepEqual(log, ['saving', 'saved a', 'idle'])
})

test('only one save of a file runs at a time', async () => {
  const { log, start } = pendingSave()
  const first = start('first')
  await start('second').done
  first.answer()
  await first.done
  assert.deepEqual(log, ['saving', 'saved first', 'idle'])
})

test('a save that finishes after another file opened is dropped', async () => {
  for (const outcome of ['answer', 'refuse'] as const) {
    const { log, saver, start } = pendingSave()
    const a = start('a')
    saver.open()
    const b = start('b') // A's save must not block this one
    a[outcome]()
    await a.done
    assert.deepEqual(log, ['saving', 'idle', 'saving'])
    b.answer()
    await b.done
    assert.deepEqual(log, ['saving', 'idle', 'saving', 'saved b', 'idle'])
  }
})
