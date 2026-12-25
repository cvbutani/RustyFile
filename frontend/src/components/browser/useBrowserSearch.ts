import { useState, useCallback, useEffect } from 'react'
import { useSearch } from '../../hooks/useSearch'
import type { SearchParams, SearchScope } from '../../lib/types'

/** Search box state for the browser view, scoped to `currentPath`. */
export function useBrowserSearch(currentPath: string) {
  const { results, total, loading, error, search, clear, isActive } = useSearch()
  const [mode, setMode] = useState(false)
  const [query, setQuery] = useState('')
  const [type, setType] = useState<SearchParams['type']>(undefined)
  const [scope, setScope] = useState<SearchScope>('names')
  const [tag, setTag] = useState<number | null>(null)

  const open = useCallback(() => setMode(true), [])

  const changeQuery = useCallback((value: string) => {
    setQuery(value)
    search({ q: value, scope, type, tag: tag ?? undefined, path: currentPath || undefined })
  }, [search, scope, type, tag, currentPath])

  const changeType = useCallback((next: SearchParams['type']) => {
    setType(next)
    if (query.length >= 2) {
      search({ q: query, scope, type: next, tag: tag ?? undefined, path: currentPath || undefined })
    }
  }, [search, query, scope, tag, currentPath])

  const changeScope = useCallback((next: SearchScope) => {
    setScope(next)
    if (query.length >= 2) {
      search({ q: query, scope: next, type, tag: tag ?? undefined, path: currentPath || undefined })
    }
  }, [search, query, type, tag, currentPath])

  const changeTag = useCallback((next: number | null) => {
    setTag(next)
    if (query.length >= 2) {
      search({ q: query, scope, type, tag: next ?? undefined, path: currentPath || undefined })
    }
  }, [search, query, scope, type, currentPath])

  /** Run the shown search again, after something it lists has changed. */
  const rerun = useCallback(() => {
    if (!isActive) return
    search({ q: query, scope, type, tag: tag ?? undefined, path: currentPath || undefined }, { silent: true })
  }, [isActive, search, query, scope, type, tag, currentPath])

  const close = useCallback(() => {
    setQuery('')
    setType(undefined)
    setScope('names')
    setTag(null)
    clear()
    setMode(false)
  }, [clear])

  useEffect(() => {
    const handleKeyDown = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key === 'f') {
        e.preventDefault()
        setMode(true)
      }
    }
    window.addEventListener('keydown', handleKeyDown)
    return () => window.removeEventListener('keydown', handleKeyDown)
  }, [])

  return {
    mode, query, type, scope, tag,
    results, total, loading, error, isActive,
    open, close, changeQuery, changeType, changeScope, changeTag, rerun,
  }
}

export type BrowserSearch = ReturnType<typeof useBrowserSearch>
