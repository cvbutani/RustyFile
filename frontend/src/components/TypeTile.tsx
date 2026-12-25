import { createElement } from 'react'
import { getFileIcon } from '../lib/icons'
import type { FileEntry } from '../lib/types'

/** 36px plate carrying the file-type icon. */
export default function TypeTile({ entry }: { entry: FileEntry }) {
  const tone = entry.is_dir
    ? 'bg-accent-tint text-accent'
    : entry.mime_type?.startsWith('image/')
      ? 'bg-ok-tint text-ok'
      : 'bg-surface text-ink-2'

  return (
    <span className={`shrink-0 flex items-center justify-center size-9 rounded-lg border border-rule ${tone}`}>
      {/* getFileIcon returns a statically defined icon component from a lookup table. */}
      {createElement(getFileIcon(entry), { width: 20, height: 20, strokeWidth: 1.8 })}
    </span>
  )
}
