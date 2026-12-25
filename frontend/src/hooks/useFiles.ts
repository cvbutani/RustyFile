import { useState, useEffect, useCallback, useRef } from 'react'
import { api } from '../api/client'
import { encodeFsPath } from '../lib/paths'
import { useFileEvents } from './useFileEvents'
import type { DirListing } from '../lib/types'

export function useFiles(path: string) {
  const [listing, setListing] = useState<DirListing | null>(null)
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState<string | null>(null)
  const mountedRef = useRef(true)
  // The folder being shown, so that work started for an earlier one is dropped.
  // Declared before the fetching effect, which must see the new value.
  const pathRef = useRef(path)
  useEffect(() => {
    pathRef.current = path
  }, [path])

  const fetchListing = useCallback(async (signal?: AbortSignal, silent = false) => {
    if (!mountedRef.current || pathRef.current !== path) return
    if (!silent) {
      setLoading(true)
      setError(null)
    }
    try {
      const res = await api.get<DirListing>(`/api/fs/${encodeFsPath(path)}`, signal)
      if (mountedRef.current && pathRef.current === path) setListing(res)
    } catch (e: unknown) {
      if (e instanceof DOMException && e.name === 'AbortError') return
      if (mountedRef.current && pathRef.current === path) {
        const message = e instanceof Error ? e.message : 'Failed to load'
        setError(message)
      }
    } finally {
      if (mountedRef.current && pathRef.current === path) setLoading(false)
    }
  }, [path])

  useEffect(() => {
    mountedRef.current = true
    const controller = new AbortController()
    fetchListing(controller.signal)
    return () => {
      controller.abort()
      mountedRef.current = false
    }
  }, [fetchListing])

  // Live updates: silently re-fetch when the server reports a change in the
  // currently-viewed directory (SSE), without flashing the loading state.
  const silentRefresh = useCallback(() => {
    void fetchListing(undefined, true)
  }, [fetchListing])
  useFileEvents(path, silentRefresh)

  const deleteItem = useCallback(
    async (itemPath: string) => {
      await api.delete(`/api/fs/${encodeFsPath(itemPath)}`)
      await fetchListing()
    },
    [fetchListing],
  )

  // "Select all" goes through this, so that a paged listing can first load the rest.
  const loadAll = useCallback(async () => listing?.items ?? [], [listing])

  const createDir = useCallback(
    async (dirPath: string) => {
      await api.post(`/api/fs/${encodeFsPath(dirPath)}`, { type: 'directory' })
      await fetchListing()
    },
    [fetchListing],
  )

  return { listing, loading, error, refresh: fetchListing, loadAll, deleteItem, createDir }
}
