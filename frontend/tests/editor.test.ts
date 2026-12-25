import test from 'node:test'
import assert from 'node:assert/strict'
import { editableText } from '../src/lib/editorText.ts'

test('a file the server sent no content for is not editable', () => {
  assert.equal(editableText({}), null)
})

test('an empty file is editable', () => {
  assert.equal(editableText({ content: '' }), '')
  assert.equal(editableText({ content: 'a' }), 'a')
})
