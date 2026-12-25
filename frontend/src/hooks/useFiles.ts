import { useState, useEffect, useCallback, useRef } from 'react'
import { api } from '../api/client'
import { encodeFsPath } from '../lib/paths'
import {
  ALL_ITEMS,
  PAGE_SIZE,
  appendPage,
  listingQuery,
  parseSort,
  windowLimit,
  type SortState,
} from '../lib/listing'
import { readPreference, writePreference } from '../lib/preferences'
import { useFileEvents } from './useFileEvents'
import type { DirListing, FileEntry } from '../lib/types'

const SORT_KEY = 'rustyfile.sort'

/** The pages loaded so far, with the folder and sort that their cursor is bound to. */
interface Loaded {
  path: string
  sort: SortState
  listing: DirListing
}

const getPage = (path: string, sort: SortState, limit: number, cursor?: string, signal?: AbortSignal) =>
  api.get<DirListing>(`/api/fs/${encodeFsPath(path)}?${listingQuery(sort, limit, cursor)}`, signal)

const messageOf = (e: unknown) => (e instanceof Error ? e.message : 'Failed to load')

export function useFiles(path: string) {
  const [listing, setListing] = useState<DirListing | null>(null)
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState<string | null>(null)
  const [loadingMore, setLoadingMore] = useState(false)
  const [moreError, setMoreError] = useState<string | null>(null)
  const [sort, setSortState] = useState<SortState>(() => parseSort(readPreference(SORT_KEY)))
  const sortRef = useRef(sort)
  const loadedRef = useRef<Loaded | null>(null)
  // Listing requests run one at a time, each starting from what the last one left.
  const queueRef = useRef<Promise<unknown>>(Promise.resolve())
  // The "load more" in flight, if any. Only it may clear the loading state.
  const moreRef = useRef<object | null>(null)
  const mountedRef = useRef(true)
  // The folder being shown, so that work started for an earlier one is dropped.
  // Declared before the fetching effect, which must see the new value.
  const pathRef = useRef(path)
  useEffect(() => {
    pathRef.current = path
  }, [path])

  const isCurrent = useCallback(() => mountedRef.current && pathRef.current === path, [path])

  const enqueue = useCallback(<T,>(task: () => Promise<T>): Promise<T> => {
    const run = queueRef.current.then(task)
    queueRef.current = run.catch(() => {})
    return run
  }, [])

  const commit = useCallback(
    (next: DirListing, nextSort: SortState) => {
      loadedRef.current = { path, sort: nextSort, listing: next }
      setListing(next)
      setError(null)
      setMoreError(null)
    },
    [path],
  )

  /** Fetches the listing again, keeping every page that is already loaded. */
  const fetchListing = useCallback(
    async (signal?: AbortSignal, silent = false) => {
      if (!isCurrent()) return
      if (!silent) {
        setLoading(true)
        setError(null)
      }
      await enqueue(async () => {
        if (!isCurrent()) return
        const loaded = loadedRef.current
        const wanted = sortRef.current
        try {
          const limit = windowLimit(loaded?.path === path ? loaded.listing : null)
          const res = await getPage(path, wanted, limit, undefined, signal)
          if (isCurrent()) commit(res, wanted)
        } catch (e: unknown) {
          if (e instanceof DOMException && e.name === 'AbortError') return
          if (isCurrent()) setError(messageOf(e))
        } finally {
          if (isCurrent()) setLoading(false)
        }
      })
    },
    [path, isCurrent, enqueue, commit],
  )

  useEffect(() => {
    mountedRef.current = true
    loadedRef.current = null
    // Do not wait behind requests for the folder just left.
    queueRef.current = Promise.resolve()
    moreRef.current = null
    setLoadingMore(false)
    setMoreError(null)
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

  const setSort = useCallback(
    (next: SortState) => {
      sortRef.current = next
      setSortState(next)
      writePreference(SORT_KEY, `${next.field}:${next.order}`)
      void fetchListing(undefined, true)
    },
    [fetchListing],
  )

  const loadMore = useCallback(async () => {
    if (moreRef.current) return
    const request = {}
    moreRef.current = request
    setLoadingMore(true)
    setMoreError(null)
    try {
      await enqueue(async () => {
        const loaded = loadedRef.current
        const cursor = loaded?.listing.next_cursor
        if (!isCurrent() || loaded?.path !== path || !cursor) return
        const res = await getPage(path, loaded.sort, PAGE_SIZE, cursor)
        if (isCurrent() && loadedRef.current === loaded) {
          commit(appendPage(loaded.listing, res), loaded.sort)
        }
      })
    } catch (e: unknown) {
      if (isCurrent() && moreRef.current === request) setMoreError(messageOf(e))
    } finally {
      if (moreRef.current === request) {
        moreRef.current = null
        setLoadingMore(false)
      }
    }
  }, [path, isCurrent, enqueue, commit])

  // "Select all" goes through this, so that a paged listing first loads the rest.
  // One request for everything, so the result cannot skip entries between pages.
  const loadAll = useCallback(
    (): Promise<FileEntry[]> =>
      enqueue(async () => {
        if (!isCurrent()) return []
        const loaded = loadedRef.current
        if (loaded?.path === path && !loaded.listing.next_cursor) return loaded.listing.items
        const wanted = sortRef.current
        const res = await getPage(path, wanted, ALL_ITEMS)
        if (!isCurrent()) return []
        commit(res, wanted)
        return res.items
      }),
    [path, isCurrent, enqueue, commit],
  )

  // Silent, so that the loaded pages stay on screen where they were scrolled to.
  const deleteItem = useCallback(
    async (itemPath: string) => {
      await api.delete(`/api/fs/${encodeFsPath(itemPath)}`)
      await fetchListing(undefined, true)
    },
    [fetchListing],
  )

  const createDir = useCallback(
    async (dirPath: string) => {
      await api.post(`/api/fs/${encodeFsPath(dirPath)}`, { type: 'directory' })
      await fetchListing(undefined, true)
    },
    [fetchListing],
  )

  return {
    listing,
    loading,
    error,
    sort,
    setSort,
    loadMore,
    loadingMore,
    moreError,
    refresh: fetchListing,
    loadAll,
    deleteItem,
    createDir,
  }
}
