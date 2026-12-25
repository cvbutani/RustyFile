import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { Refresh, Xmark } from 'iconoir-react'
import { api } from '../api/client'
import { useOpenEntry } from '../hooks/useOpenEntry'
import { downloadSelectionAsZip } from '../lib/archive'
import {
  isNotFound,
  isWithin,
  LOOKUP_CONCURRENCY,
  lookupEntries,
  mapLimit,
  parentPath,
  topmost,
  type FsAnswer,
  type Lookup,
} from '../lib/entryLookup'
import type { ActionContext } from '../lib/fileActions'
import { encodeFsPath } from '../lib/paths'
import { errorBanner, iconButton, ledgerLabel, meta, pageTitle, primaryButton, textButton } from '../lib/ui'
import FileActionsProvider from './actions/FileActionsProvider'
import SelectionBar from './browser/SelectionBar'
import FileRow from './FileRow'
import Loading from './Loading'

export interface PathItem {
  path: string
  /** Unix seconds, shown in place of the file's modification time. */
  ts?: number
}

interface PathListProps {
  title: string
  dateLabel: string
  emptyTitle: string
  emptyHint: string
  viewKey: string
  /** Null until loaded. Must keep its identity while unchanged. */
  items: PathItem[] | null
  loadError: string | null
  /** Re-fetch `items`; failures show up in `loadError`. */
  reload: () => Promise<void>
}

/** A page of files and folders known only by path. */
export default function PathList({
  title,
  dateLabel,
  emptyTitle,
  emptyHint,
  viewKey,
  items,
  loadError,
  reload,
}: PathListProps) {
  const [lookup, setLookup] = useState<(Lookup & { items: PathItem[] }) | null>(null)
  // Bumped to look the same paths up again.
  const [generation, setGeneration] = useState(0)
  const [actionError, setActionError] = useState<string | null>(null)
  const [actionNotice, setActionNotice] = useState<string | null>(null)
  const [pendingDelete, setPendingDelete] = useState<string | null>(null)
  const [deleting, setDeleting] = useState(false)
  const [selected, setSelected] = useState<Set<string>>(new Set())
  const openEntry = useOpenEntry()

  useEffect(() => {
    if (!items) return
    const controller = new AbortController()
    void lookupEntries(
      items.map((item) => item.path),
      async (path) => {
        // Stops the queued requests of a lookup that has been replaced.
        controller.signal.throwIfAborted()
        const url = path ? `/api/fs/${encodeFsPath(path)}` : '/api/fs'
        return api.get<FsAnswer>(url, controller.signal)
      },
    ).then((result) => {
      if (!controller.signal.aborted) setLookup({ ...result, items })
    })
    return () => controller.abort()
  }, [items, generation])

  // While a newer list is being looked up, the entries already known stay up.
  const rows = useMemo(
    () =>
      (items ?? []).flatMap(({ path, ts }) => {
        const entry = lookup?.found.get(path)
        if (!entry) return []
        return ts === undefined ? [entry] : [{ ...entry, modified: new Date(ts * 1000).toISOString() }]
      }),
    [items, lookup],
  )
  const failedCount = (items ?? []).filter((item) => lookup?.failed.has(item.path)).length

  // Rows that have gone cannot stay selected.
  const selectedRows = rows.filter((entry) => selected.has(entry.path))

  const reloadRef = useRef(reload)
  useLayoutEffect(() => {
    reloadRef.current = reload
  }, [reload])

  const refresh = useCallback(async () => {
    await reloadRef.current()
    setGeneration((g) => g + 1)
  }, [])

  const clearSelection = useCallback(() => setSelected(new Set()), [])

  const toggleSelect = useCallback((path: string) => {
    setSelected((prev) => {
      const next = new Set(prev)
      if (!next.delete(path)) next.add(path)
      return next
    })
  }, [])

  const actionContext = useMemo<ActionContext>(
    () => ({
      refresh,
      reportError: setActionError,
      reportNotice: setActionNotice,
      clearSelection,
    }),
    [refresh, clearSelection],
  )

  const deletePaths = async (paths: string[]) => {
    setActionError(null)
    setDeleting(true)
    const targets = topmost(paths)
    const results = await mapLimit(targets, LOOKUP_CONCURRENCY, async (path) => {
      try {
        await api.delete(`/api/fs/${encodeFsPath(path)}`)
      } catch (err) {
        if (!isNotFound(err)) throw err
      }
    })
    const gone = targets.filter((_, i) => results[i].status === 'fulfilled')
    setLookup(
      (prev) =>
        prev && {
          ...prev,
          found: new Map([...prev.found].filter(([path]) => !isWithin(path, gone))),
        },
    )
    const failed = results.filter((r) => r.status === 'rejected')
    if (failed.length === 1 && targets.length === 1) {
      const reason: unknown = failed[0].reason
      setActionError(reason instanceof Error ? reason.message : 'Failed to delete item')
    } else if (failed.length > 0) {
      setActionError(`${failed.length} of ${targets.length} item(s) failed to delete`)
    }
    await refresh()
    setDeleting(false)
  }

  const confirmDelete = async () => {
    if (!pendingDelete) return
    const path = pendingDelete
    setPendingDelete(null)
    await deletePaths([path])
  }

  const bulkDelete = async () => {
    await deletePaths(selectedRows.map((entry) => entry.path))
    clearSelection()
  }

  const settled = items !== null && (items.length === 0 || lookup?.items === items)
  const selectMode = selectedRows.length > 0

  let body
  if (rows.length > 0) {
    body = (
      <>
        <div className="sticky top-0 z-10 bg-ground hidden md:grid grid-cols-[1fr_110px_150px_168px] items-center h-9 shrink-0 px-6 border-b border-rule">
          <span className={ledgerLabel}>Name</span>
          <span className={ledgerLabel}>Size</span>
          <span className={ledgerLabel}>{dateLabel}</span>
          <span />
        </div>
        {rows.map((entry) => (
          <div key={entry.path}>
            <FileRow
              entry={entry}
              onItemClick={openEntry}
              onDelete={setPendingDelete}
              isSelected={selected.has(entry.path)}
              selectMode={selectMode}
              onToggleSelect={toggleSelect}
            />
            {parentPath(entry.path) && (
              <div className={`${meta} px-4 md:pl-[88px] py-1 border-b border-rule truncate`}>
                In {parentPath(entry.path)}
              </div>
            )}
          </div>
        ))}
      </>
    )
  } else if (!settled) {
    body = loadError && items === null ? null : <Loading />
  } else if (failedCount === 0) {
    body = (
      <div className="py-12 px-6 text-center">
        <p className="font-display font-semibold text-[30px] leading-tight">{emptyTitle}</p>
        <p className="text-[15px] text-ink-2 mt-2">{emptyHint}</p>
      </div>
    )
  }

  const error =
    actionError ??
    loadError ??
    (failedCount > 0 ? `${failedCount} item(s) couldn't be loaded. Refresh to try again.` : null)

  return (
    <FileActionsProvider ctx={actionContext} viewKey={viewKey}>
      <div className="flex-1 flex flex-col overflow-hidden">
        {error && (
          <div role="alert" className={errorBanner}>
            <span className="flex-1">{error}</span>
            {actionError && (
              <button onClick={() => setActionError(null)} className={iconButton} title="Dismiss" aria-label="Dismiss">
                <Xmark width={18} height={18} strokeWidth={1.8} />
              </button>
            )}
          </div>
        )}

        {actionNotice && (
          <div role="status" className="bg-surface border-b border-rule px-4 py-2.5 flex items-center gap-3 text-[14px]">
            <span className="flex-1">{actionNotice}</span>
            <button onClick={() => setActionNotice(null)} className={iconButton} title="Dismiss" aria-label="Dismiss">
              <Xmark width={18} height={18} strokeWidth={1.8} />
            </button>
          </div>
        )}

        {pendingDelete && (
          <div role="alertdialog" className="bg-surface border-b border-rule px-4 py-2 flex flex-wrap items-center gap-2">
            <span className="text-[15px] font-medium flex-1 min-w-0 truncate">
              Delete {pendingDelete.split('/').pop()}?
            </span>
            <button onClick={() => setPendingDelete(null)} className={textButton}>
              Cancel
            </button>
            <button onClick={() => void confirmDelete()} className={`${primaryButton} !bg-danger`}>
              Delete
            </button>
          </div>
        )}

        {selectMode && (
          <SelectionBar
            count={selectedRows.length}
            entries={selectedRows}
            onSelectAll={() => setSelected(new Set(rows.map((entry) => entry.path)))}
            onClear={clearSelection}
            onDownloadZip={() => downloadSelectionAsZip(selectedRows.map((entry) => entry.path))}
            onDelete={() => void bulkDelete()}
            deleting={deleting}
          />
        )}

        <header className="flex items-center justify-between gap-3 px-4 md:px-6 py-4 border-b border-rule">
          <h2 className={pageTitle}>{title}</h2>
          <button
            type="button"
            onClick={() => void refresh()}
            className={iconButton}
            aria-label={`Refresh ${title.toLowerCase()}`}
            title="Refresh"
          >
            <Refresh width={20} height={20} strokeWidth={1.8} />
          </button>
        </header>

        <div className="flex-1 overflow-y-auto pb-6">{body}</div>
      </div>
    </FileActionsProvider>
  )
}
