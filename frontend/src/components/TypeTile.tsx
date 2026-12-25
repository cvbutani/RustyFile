import { createElement, useState } from 'react'
import { getFileIcon } from '../lib/icons'
import { thumbnailUrl } from '../lib/listing'
import type { FileEntry } from '../lib/types'

/**
 * Plate carrying the file-type icon, covered by a thumbnail for images and videos. 36px by
 * default; `large` fills its container's width as a square.
 */
export default function TypeTile({ entry, large = false }: { entry: FileEntry; large?: boolean }) {
  const tone = entry.is_dir
    ? 'bg-accent-tint text-accent'
    : entry.mime_type?.startsWith('image/')
      ? 'bg-ok-tint text-ok'
      : 'bg-surface text-ink-2'

  const src = thumbnailUrl(entry, large ? 300 : 128)
  // Remembered per address, so that a changed file is tried again.
  const [failed, setFailed] = useState<string | null>(null)
  const iconSize = large ? 40 : 20

  return (
    <span
      className={`relative overflow-hidden shrink-0 flex items-center justify-center rounded-lg border border-rule ${
        large ? 'w-full aspect-square' : 'size-9'
      } ${tone}`}
    >
      {/* getFileIcon returns a statically defined icon component from a lookup table. */}
      {createElement(getFileIcon(entry), { width: iconSize, height: iconSize, strokeWidth: 1.8 })}
      {src && src !== failed && (
        <img
          src={src}
          alt=""
          loading="lazy"
          decoding="async"
          onError={() => setFailed(src)}
          className="absolute inset-0 size-full object-cover"
        />
      )}
    </span>
  )
}
