import { useCallback } from 'react'
import { useNavigate } from 'react-router'
import { encodeFsPath, isTextFile } from '../lib/paths'
import type { FileEntry } from '../lib/types'

/** Open an entry in the view that suits its type. */
export function useOpenEntry() {
  const navigate = useNavigate()

  return useCallback((entry: FileEntry) => {
    const encoded = encodeFsPath(entry.path)
    if (entry.is_dir) {
      navigate(`/browse/${encoded}`)
    } else if (
      entry.mime_type?.startsWith('video/') ||
      entry.mime_type?.startsWith('audio/')
    ) {
      navigate(`/play/${encoded}`)
    } else if (isTextFile(entry)) {
      navigate(`/edit/${encoded}`)
    } else if (entry.mime_type?.startsWith('image/')) {
      navigate(`/preview/${encoded}`)
    } else {
      window.open(`/api/fs/download/${encoded}`, '_blank')
    }
  }, [navigate])
}
