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

  const open = useCallback(() => setMode(true), [])

  const changeQuery = useCallback((value: string) => {
    setQuery(value)
    search({ q: value, scope, type, path: currentPath || undefined })
  }, [search, scope, type, currentPath])

  const changeType = useCallback((next: SearchParams['type']) => {
    setType(next)
    if (query.length >= 2) {
      search({ q: query, scope, type: next, path: currentPath || undefined })
    }
  }, [search, query, scope, currentPath])

  const changeScope = useCallback((next: SearchScope) => {
    setScope(next)
    if (query.length >= 2) {
      search({ q: query, scope: next, type, path: currentPath || undefined })
    }
  }, [search, query, type, currentPath])

  /** Run the shown search again, after something it lists has changed. */
  const rerun = useCallback(() => {
    if (isActive) search({ q: query, scope, type, path: currentPath || undefined }, { silent: true })
  }, [isActive, search, query, scope, type, currentPath])

  const close = useCallback(() => {
    setQuery('')
    setType(undefined)
    setScope('names')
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
    mode, query, type, scope,
    results, total, loading, error, isActive,
    open, close, changeQuery, changeType, changeScope, rerun,
  }
}

export type BrowserSearch = ReturnType<typeof useBrowserSearch>
