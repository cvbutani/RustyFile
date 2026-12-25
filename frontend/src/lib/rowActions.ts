// Kept free of React so `node --test` can load it.
import { directoryZipUrl } from './archive.ts'
import type { FileAction } from './fileActions.ts'
import { encodeFsPath } from './paths.ts'
import type { FileEntry } from './types.ts'

export function downloadHref(entry: Pick<FileEntry, 'path' | 'is_dir'>): string {
  return entry.is_dir ? directoryZipUrl(entry.path) : `/api/fs/download/${encodeFsPath(entry.path)}`
}

interface RowHandlers {
  /** Absent where the view has no selection. */
  select?: (path: string) => void
  download: (href: string) => void
  delete: (path: string) => void
}

/** What a touch row offers in its menu, having no room for the desktop row's buttons. */
export function rowMenuActions(
  entry: FileEntry,
  icons: Record<'select' | 'download' | 'delete', FileAction['icon']>,
  handlers: RowHandlers,
): FileAction[] {
  const { select } = handlers
  return [
    ...(select
      ? [{ id: 'row-select', label: 'Select', icon: icons.select, run: () => select(entry.path) }]
      : []),
    {
      id: 'row-download',
      label: entry.is_dir ? 'Download as ZIP' : 'Download',
      icon: icons.download,
      run: () => handlers.download(downloadHref(entry)),
    },
    {
      id: 'row-delete',
      label: 'Delete',
      icon: icons.delete,
      danger: true,
      run: () => handlers.delete(entry.path),
    },
  ]
}
