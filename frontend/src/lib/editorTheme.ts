import { EditorView } from '@codemirror/view'
import { HighlightStyle, syntaxHighlighting } from '@codemirror/language'
import { tags as t } from '@lezer/highlight'
import type { Extension } from '@codemirror/state'

/**
 * CodeMirror theme on the Foundry tokens (see tailwind.css), so it follows
 * the light/dark scheme without reconfiguring the editor.
 */
const chrome = EditorView.theme(
  {
    '&': {
      backgroundColor: 'var(--f-code-surface)',
      color: 'var(--f-ink)',
      fontSize: '13px',
      height: '100%',
    },
    '.cm-scroller': {
      fontFamily: 'var(--font-mono)',
      lineHeight: '21px',
    },
    '.cm-content': {
      padding: '16px 0',
      caretColor: 'var(--f-accent)',
    },
    '.cm-line': {
      padding: '0 16px',
    },
    '.cm-cursor, .cm-dropCursor': {
      borderLeftColor: 'var(--f-accent)',
    },
    '&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground, .cm-selectionBackground, .cm-content ::selection':
      {
        backgroundColor: 'var(--f-accent-tint)',
      },
    '.cm-activeLine': {
      backgroundColor: 'transparent',
    },
    '.cm-gutters': {
      backgroundColor: 'var(--f-surface)',
      color: 'var(--f-ink-3)',
      borderRight: '1px solid var(--f-rule)',
    },
    '.cm-lineNumbers .cm-gutterElement': {
      minWidth: '40px',
      padding: '0 8px 0 4px',
    },
    '.cm-activeLineGutter': {
      backgroundColor: 'var(--f-surface-raised)',
      color: 'var(--f-ink)',
    },
    '.cm-matchingBracket, &.cm-focused .cm-matchingBracket': {
      backgroundColor: 'var(--f-accent-tint)',
      outline: '1px solid var(--f-accent)',
    },
    '.cm-nonmatchingBracket, &.cm-focused .cm-nonmatchingBracket': {
      backgroundColor: 'var(--f-accent-tint)',
    },
    '.cm-searchMatch': {
      backgroundColor: 'var(--f-accent-tint)',
      outline: '1px solid var(--f-rule-strong)',
    },
    '.cm-searchMatch.cm-searchMatch-selected': {
      backgroundColor: 'var(--f-surface-sunken)',
    },
    '.cm-selectionMatch': {
      backgroundColor: 'var(--f-surface-raised)',
    },
    '.cm-panels': {
      backgroundColor: 'var(--f-surface)',
      color: 'var(--f-ink)',
      fontFamily: 'var(--font-mono)',
    },
    '.cm-panels.cm-panels-top': {
      borderBottom: '1px solid var(--f-rule)',
    },
    '.cm-panels.cm-panels-bottom': {
      borderTop: '1px solid var(--f-rule)',
    },
    '.cm-panel button, .cm-panel input': {
      borderRadius: '8px',
    },
    '.cm-tooltip': {
      backgroundColor: 'var(--f-surface-raised)',
      border: '1px solid var(--f-rule)',
      borderRadius: '8px',
    },
    '.cm-foldPlaceholder': {
      backgroundColor: 'var(--f-surface-sunken)',
      border: 'none',
      color: 'var(--f-ink-3)',
    },
  },
)

const highlight = HighlightStyle.define([
  { tag: t.heading, color: 'var(--f-code-heading)', fontWeight: '500' },
  {
    tag: [t.keyword, t.propertyName, t.tagName, t.attributeName, t.definitionKeyword, t.link, t.url],
    color: 'var(--f-code-key)',
  },
  { tag: [t.string, t.number, t.bool, t.atom, t.regexp], color: 'var(--f-code-string)' },
  { tag: [t.comment, t.meta], color: 'var(--f-code-comment)' },
  { tag: t.strong, fontWeight: '600' },
  { tag: t.emphasis, fontStyle: 'italic' },
])

export const editorTheme: Extension = [
  chrome,
  syntaxHighlighting(highlight),
]
