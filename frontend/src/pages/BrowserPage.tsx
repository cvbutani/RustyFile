import { useState, useCallback, useEffect, useLayoutEffect, useMemo, useRef } from 'react'
import { useLocation, useOutletContext } from 'react-router'
import { Xmark } from 'iconoir-react'
import { api } from '../api/client'
import { downloadSelectionAsZip } from '../lib/archive'
import { bulkDeletePaths } from '../lib/bulkDelete'
import { useFiles } from '../hooks/useFiles'
import type { AddTree } from '../hooks/useTusUpload'
import { useDragDrop } from '../hooks/useDragDrop'
import type { UploadTree } from '../lib/uploadTree'
import { useOpenEntry } from '../hooks/useOpenEntry'
import { extractFsPath } from '../lib/paths'
import { resolveSelection, type ActionContext } from '../lib/fileActions'
import DropZone from '../components/DropZone'
import UploadFAB from '../components/UploadFAB'
import FileActionsProvider from '../components/actions/FileActionsProvider'
import BrowserListing from '../components/browser/BrowserListing'
import SelectionBar from '../components/browser/SelectionBar'
import Toolbar from '../components/browser/Toolbar'
import { useTags } from '../components/tags/store'
import { withTag } from '../lib/tags'
import { useBrowserSearch } from '../components/browser/useBrowserSearch'
import { errorBanner, iconButton, primaryButton, textButton } from '../lib/ui'

export default function BrowserPage() {
  const location = useLocation()
  // Extract path from URL: /browse/path/to/dir -> "path/to/dir"
  const currentPath = extractFsPath(location.pathname, '/browse/')

  const files = useFiles(currentPath)
  const { listing, refresh, loadAll, deleteItem, createDir } = files
  const addTree = useOutletContext<AddTree>()
  const upload = useCallback(
    (tree: UploadTree | Promise<UploadTree>) => void addTree(tree, currentPath),
    [addTree, currentPath],
  )
  const { isDragging, dragHandlers, uploadFromPicker, uploadFolderFromPicker } =
    useDragDrop(upload)

  useEffect(() => {
    const reload = () => void refresh(undefined, true)
    window.addEventListener('rustyfile:uploads-done', reload)
    return () => window.removeEventListener('rustyfile:uploads-done', reload)
  }, [refresh])

  // Action error state (surfaced in UI instead of console.error)
  const [actionError, setActionError] = useState<string | null>(null)

  // Success notice state (e.g. extraction finished)
  const [actionNotice, setActionNotice] = useState<string | null>(null)

  // Path of the archive currently being extracted (disables its button)
  const [extracting, setExtracting] = useState<string | null>(null)

  // Inline delete confirmation state
  const [pendingDelete, setPendingDelete] = useState<string | null>(null)

  // Multi-select state
  const [selected, setSelected] = useState<Set<string>>(new Set())
  const [bulkDeleting, setBulkDeleting] = useState(false)

  const search = useBrowserSearch(currentPath)
  const [tagFilter, setTagFilter] = useState<number | null>(null)
  const { byPath } = useTags()
  const handleNavigate = useOpenEntry()

  const toggleSelect = useCallback((path: string) => {
    setSelected((prev) => {
      const next = new Set(prev)
      if (next.has(path)) {
        next.delete(path)
      } else {
        next.add(path)
      }
      return next
    })
  }, [])

  // The folder on screen now, for work that finishes after a navigation.
  const pathRef = useRef(currentPath)
  useEffect(() => {
    pathRef.current = currentPath
  }, [currentPath])

  const selectAll = useCallback(async () => {
    try {
      const all = await loadAll()
      if (pathRef.current === currentPath) {
        setSelected(new Set(withTag(all, byPath, tagFilter).map((i) => i.path)))
      }
    } catch (err) {
      setActionError(err instanceof Error ? err.message : 'Failed to select all')
    }
  }, [loadAll, currentPath, byPath, tagFilter])

  const clearSelection = useCallback(() => {
    setSelected(new Set())
  }, [])

  const bulkDelete = useCallback(async () => {
    if (selected.size === 0) return
    setActionError(null)
    setBulkDeleting(true)
    try {
      const failed = await bulkDeletePaths(Array.from(selected))
      await refresh()
      setSelected(new Set())
      if (failed > 0) {
        setActionError(`${failed} of ${selected.size} item(s) failed to delete`)
      }
    } catch (err) {
      setActionError(err instanceof Error ? err.message : 'Bulk delete failed')
    } finally {
      setBulkDeleting(false)
    }
  }, [selected, refresh])

  const downloadZip = useCallback(() => {
    if (selected.size === 0) return
    downloadSelectionAsZip(Array.from(selected))
  }, [selected])

  const handleExtract = useCallback(async (path: string) => {
    if (extracting) return
    setActionError(null)
    setActionNotice(null)
    setExtracting(path)
    try {
      const res = await api.post<{ message: string }>('/api/archive/extract', { path })
      setActionNotice(res.message)
      await refresh()
    } catch (err) {
      setActionError(err instanceof Error ? err.message : 'Extraction failed')
    } finally {
      setExtracting(null)
    }
  }, [refresh, extracting])

  const handleDelete = useCallback((path: string) => {
    setPendingDelete(path)
  }, [])

  const confirmDelete = useCallback(async () => {
    if (!pendingDelete) return
    setActionError(null)
    try {
      await deleteItem(pendingDelete)
      refreshRef.current.rerunSearch()
      setPendingDelete(null)
    } catch (err) {
      setActionError(err instanceof Error ? err.message : 'Failed to delete item')
    }
  }, [pendingDelete, deleteItem])

  const cancelDelete = useCallback(() => {
    setPendingDelete(null)
  }, [])

  const handleCreateDir = useCallback(async (name: string) => {
    setActionError(null)
    try {
      const dirPath = currentPath ? `${currentPath}/${name}` : name
      await createDir(dirPath)
      return true
    } catch (err) {
      setActionError(err instanceof Error ? err.message : 'Failed to create folder')
      return false
    }
  }, [currentPath, createDir])

  // An action may call `refresh` long after it was picked, by which time the
  // folder or the search can have changed: read both at call time.
  const refreshRef = useRef({ refresh, rerunSearch: search.rerun })
  useLayoutEffect(() => {
    refreshRef.current = { refresh, rerunSearch: search.rerun }
  }, [refresh, search.rerun])

  const actionContext = useMemo<ActionContext>(() => ({
    refresh: async () => {
      refreshRef.current.rerunSearch()
      await refreshRef.current.refresh(undefined, true)
    },
    reportError: setActionError,
    reportNotice: setActionNotice,
    clearSelection,
  }), [clearSelection])

  return (
    <FileActionsProvider ctx={actionContext} viewKey={currentPath}>
      <div className="relative flex-1 flex flex-col overflow-hidden" {...dragHandlers}>
        {/* Drop zone overlay */}
        <DropZone visible={isDragging} targetPath={currentPath} />

        {/* Action error banner */}
        {actionError && (
          <div role="alert" className={errorBanner}>
            <span className="flex-1">{actionError}</span>
            <button onClick={() => setActionError(null)} className={iconButton} title="Dismiss" aria-label="Dismiss">
              <Xmark width={18} height={18} strokeWidth={1.8} />
            </button>
          </div>
        )}

        {/* Action notice banner (success / progress) */}
        {(actionNotice || extracting) && (
          <div role="status" className="bg-surface border-b border-rule px-4 py-2.5 flex items-center gap-3 text-[14px]">
            <span className="flex-1">
              {extracting ? `Extracting ${extracting.split('/').pop()}…` : actionNotice}
            </span>
            {!extracting && (
              <button onClick={() => setActionNotice(null)} className={iconButton} title="Dismiss" aria-label="Dismiss">
                <Xmark width={18} height={18} strokeWidth={1.8} />
              </button>
            )}
          </div>
        )}

        {/* Inline delete confirmation */}
        {pendingDelete && (
          <div role="alertdialog" className="bg-surface border-b border-rule px-4 py-2 flex flex-wrap items-center gap-2">
            <span className="text-[15px] font-medium flex-1 min-w-0 truncate">
              Delete {pendingDelete.split('/').pop()}?
            </span>
            <button onClick={cancelDelete} className={textButton}>
              Cancel
            </button>
            <button onClick={confirmDelete} className={`${primaryButton} !bg-danger`}>
              Delete
            </button>
          </div>
        )}

        {/* Bulk selection bar */}
        {selected.size > 0 && (
          <SelectionBar
            count={selected.size}
            entries={resolveSelection(selected, listing?.items ?? [])}
            onSelectAll={selectAll}
            onClear={clearSelection}
            onDownloadZip={downloadZip}
            onDelete={bulkDelete}
            deleting={bulkDeleting}
          />
        )}

        <Toolbar
          currentPath={currentPath}
          search={search}
          onRefresh={() => refresh()}
          onUpload={uploadFromPicker}
          onUploadFolder={uploadFolderFromPicker}
          onCreateDir={handleCreateDir}
        />

        <BrowserListing
          search={search}
          files={files}
          onItemClick={handleNavigate}
          onDelete={handleDelete}
          selected={selected}
          onToggleSelect={toggleSelect}
          onExtract={handleExtract}
          tagFilter={tagFilter}
          onTagFilterChange={setTagFilter}
        />

        {/* Mobile upload FAB */}
        <UploadFAB onClick={uploadFromPicker} onFolderClick={uploadFolderFromPicker} />
      </div>
    </FileActionsProvider>
  )
}
