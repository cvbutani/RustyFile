import { useState, useCallback, useEffect } from 'react'
import { useLocation, useNavigate } from 'react-router'
import { Upload, FolderPlus, Refresh, Xmark, Check, NavArrowLeft, NavArrowRight, Trash, Download, Search as SearchIcon } from 'iconoir-react'
import { api } from '../api/client'
import { downloadSelectionAsZip } from '../lib/archive'
import { useFiles } from '../hooks/useFiles'
import { useTusUpload } from '../hooks/useTusUpload'
import { useDragDrop } from '../hooks/useDragDrop'
import { extractFsPath, encodeFsPath, isTextFile } from '../lib/paths'
import type { FileEntry, SearchParams, SearchScope } from '../lib/types'
import { useSearch } from '../hooks/useSearch'
import FileRow from '../components/FileRow'
import Breadcrumbs from '../components/Breadcrumbs'
import FileList from '../components/FileList'
import DropZone from '../components/DropZone'
import UploadFAB from '../components/UploadFAB'
import UploadManager from '../components/UploadManager'
import SearchSnippet from '../components/SearchSnippet'
import Loading from '../components/Loading'
import {
  errorBanner,
  field,
  iconButton,
  ledgerLabel,
  primaryButton,
  secondaryButton,
  textButton,
} from '../lib/ui'

const SEARCH_SCOPES: { value: SearchScope; label: string }[] = [
  { value: 'names', label: 'Names' },
  { value: 'content', label: 'Contents' },
  { value: 'both', label: 'Both' },
]

export default function BrowserPage() {
  const location = useLocation()
  const navigate = useNavigate()

  // Extract path from URL: /browse/path/to/dir -> "path/to/dir"
  const currentPath = extractFsPath(location.pathname, '/browse/')

  const { listing, loading, error, refresh, deleteItem, createDir } = useFiles(currentPath)
  const { items: uploadItems, addFiles, pauseUpload, resumeUpload, clearCompleted } =
    useTusUpload({ currentPath, onAllComplete: refresh })
  const { isDragging, dragHandlers, uploadFromPicker } = useDragDrop(addFiles)

  // Action error state (surfaced in UI instead of console.error)
  const [actionError, setActionError] = useState<string | null>(null)

  // Success notice state (e.g. extraction finished)
  const [actionNotice, setActionNotice] = useState<string | null>(null)

  // Path of the archive currently being extracted (disables its button)
  const [extracting, setExtracting] = useState<string | null>(null)

  // Inline delete confirmation state
  const [pendingDelete, setPendingDelete] = useState<string | null>(null)

  // Inline new folder state
  const [showNewFolder, setShowNewFolder] = useState(false)
  const [newFolderName, setNewFolderName] = useState('')

  // Multi-select state
  const [selected, setSelected] = useState<Set<string>>(new Set())
  const [bulkDeleting, setBulkDeleting] = useState(false)

  // Search state
  const { results: searchResults, total: searchTotal, loading: searchLoading, error: searchError, search, clear: clearSearch, isActive: isSearchActive } = useSearch()
  const [searchMode, setSearchMode] = useState(false)
  const [searchQuery, setSearchQuery] = useState('')
  const [searchType, setSearchType] = useState<SearchParams['type']>(undefined)
  const [searchScope, setSearchScope] = useState<SearchScope>('names')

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

  const selectAll = useCallback(() => {
    if (!listing) return
    setSelected(new Set(listing.items.map((i) => i.path)))
  }, [listing])

  const clearSelection = useCallback(() => {
    setSelected(new Set())
  }, [])

  const bulkDelete = useCallback(async () => {
    if (selected.size === 0) return
    setActionError(null)
    setBulkDeleting(true)
    try {
      const results = await Promise.allSettled(
        Array.from(selected).map((itemPath) =>
          api.delete(`/api/fs/${encodeFsPath(itemPath)}`)
        )
      )
      const failed = results.filter((r) => r.status === 'rejected').length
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

  const handleNavigate = useCallback((entry: FileEntry) => {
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

  const handleDelete = useCallback((path: string) => {
    setPendingDelete(path)
  }, [])

  const confirmDelete = useCallback(async () => {
    if (!pendingDelete) return
    setActionError(null)
    try {
      await deleteItem(pendingDelete)
      setPendingDelete(null)
    } catch (err) {
      setActionError(err instanceof Error ? err.message : 'Failed to delete item')
    }
  }, [pendingDelete, deleteItem])

  const cancelDelete = useCallback(() => {
    setPendingDelete(null)
  }, [])

  const handleCreateDir = useCallback(async () => {
    const name = newFolderName.trim()
    if (!name) return
    setActionError(null)
    try {
      const dirPath = currentPath ? `${currentPath}/${name}` : name
      await createDir(dirPath)
      setShowNewFolder(false)
      setNewFolderName('')
    } catch (err) {
      setActionError(err instanceof Error ? err.message : 'Failed to create folder')
    }
  }, [currentPath, newFolderName, createDir])

  const cancelNewFolder = useCallback(() => {
    setShowNewFolder(false)
    setNewFolderName('')
  }, [])

  const handleSearchChange = useCallback((value: string) => {
    setSearchQuery(value)
    search({ q: value, scope: searchScope, type: searchType, path: currentPath || undefined })
  }, [search, searchScope, searchType, currentPath])

  const handleTypeChange = useCallback((type: SearchParams['type']) => {
    setSearchType(type)
    if (searchQuery.length >= 2) {
      search({ q: searchQuery, scope: searchScope, type, path: currentPath || undefined })
    }
  }, [search, searchQuery, searchScope, currentPath])

  const handleScopeChange = useCallback((scope: SearchScope) => {
    setSearchScope(scope)
    if (searchQuery.length >= 2) {
      search({ q: searchQuery, scope, type: searchType, path: currentPath || undefined })
    }
  }, [search, searchQuery, searchType, currentPath])

  const handleClearSearch = useCallback(() => {
    setSearchQuery('')
    setSearchType(undefined)
    setSearchScope('names')
    clearSearch()
    setSearchMode(false)
  }, [clearSearch])

  useEffect(() => {
    const handleKeyDown = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key === 'f') {
        e.preventDefault()
        setSearchMode(true)
      }
    }
    window.addEventListener('keydown', handleKeyDown)
    return () => window.removeEventListener('keydown', handleKeyDown)
  }, [])

  return (
    <div className="relative flex-1 flex flex-col overflow-hidden" {...dragHandlers}>
      {/* Drop zone overlay */}
      <DropZone visible={isDragging} targetPath={currentPath} />

      {/* Upload manager */}
      <UploadManager items={uploadItems} onPause={pauseUpload} onResume={resumeUpload} onClear={clearCompleted} />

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
        <div className="bg-surface border-b border-rule px-4 py-2 flex flex-wrap items-center gap-1">
          <span className={`${ledgerLabel} mr-2`}>{selected.size} selected</span>
          <button onClick={selectAll} className={textButton}>
            All
          </button>
          <button onClick={clearSelection} className={textButton}>
            None
          </button>
          <div className="ml-auto flex items-center gap-2">
            <button onClick={downloadZip} className={secondaryButton}>
              <Download width={18} height={18} strokeWidth={1.8} />
              Download ZIP
            </button>
            <button onClick={bulkDelete} disabled={bulkDeleting} className={`${primaryButton} !bg-danger`}>
              <Trash width={18} height={18} strokeWidth={1.8} />
              {bulkDeleting ? 'Deleting…' : 'Delete'}
            </button>
            <button onClick={clearSelection} className={iconButton} title="Cancel selection" aria-label="Cancel selection">
              <Xmark width={18} height={18} strokeWidth={1.8} />
            </button>
          </div>
        </div>
      )}

      {/* Header with breadcrumbs + action buttons */}
      <header className="h-16 border-b border-rule flex items-center px-3 md:px-6 shrink-0 gap-3">
        {searchMode ? (
          <div className="flex-1 flex items-center gap-2 min-w-0">
            <input
              type="search"
              value={searchQuery}
              onChange={(e) => handleSearchChange(e.target.value)}
              onKeyDown={(e) => { if (e.key === 'Escape') handleClearSearch() }}
              className={`${field} !h-10 flex-1`}
              placeholder="Search files and folders"
              aria-label="Search files and folders"
              autoFocus
            />
            <div className="hidden sm:flex items-center shrink-0 h-10 p-0.5 gap-0.5 rounded-[10px] bg-raised">
              {SEARCH_SCOPES.map(({ value, label }) => (
                <button
                  key={value}
                  onClick={() => handleScopeChange(value)}
                  aria-pressed={searchScope === value}
                  className={`h-9 px-3 rounded-[7px] text-[13px] font-semibold transition ${
                    searchScope === value ? 'bg-surface text-accent' : 'text-ink-2 hover:text-ink'
                  }`}
                  title={`Search ${label.toLowerCase()}`}
                >
                  {label}
                </button>
              ))}
            </div>
            <select
              value={searchType || ''}
              onChange={(e) => handleTypeChange((e.target.value || undefined) as SearchParams['type'])}
              aria-label="Type filter"
              className={`${field} !h-10 !w-auto !px-2 text-[13px]`}
            >
              <option value="">All</option>
              <option value="file">Files</option>
              <option value="dir">Folders</option>
              <option value="image">Images</option>
              <option value="video">Video</option>
              <option value="audio">Audio</option>
              <option value="document">Docs</option>
            </select>
            <button onClick={handleClearSearch} className={iconButton} title="Close search" aria-label="Close search">
              <Xmark width={18} height={18} strokeWidth={1.8} />
            </button>
          </div>
        ) : (
          <>
            <div className="hidden sm:flex items-center shrink-0">
              <button onClick={() => navigate(-1)} className={iconButton} title="Back" aria-label="Back">
                <NavArrowLeft width={20} height={20} strokeWidth={1.8} />
              </button>
              <button onClick={() => navigate(1)} className={iconButton} title="Forward" aria-label="Forward">
                <NavArrowRight width={20} height={20} strokeWidth={1.8} />
              </button>
            </div>
            <Breadcrumbs
              path={currentPath}
              onNavigate={(p) => navigate(`/browse/${encodeFsPath(p)}`)}
            />

            <div className="ml-auto flex items-center gap-1 shrink-0">
              <button onClick={() => setSearchMode(true)} className={iconButton} title="Search (Ctrl+F)" aria-label="Search">
                <SearchIcon width={20} height={20} strokeWidth={1.8} />
              </button>
              <button onClick={() => refresh()} className={iconButton} title="Refresh" aria-label="Refresh">
                <Refresh width={20} height={20} strokeWidth={1.8} />
              </button>
              <button onClick={() => setShowNewFolder(true)} className={iconButton} title="New folder" aria-label="New folder">
                <FolderPlus width={20} height={20} strokeWidth={1.8} />
              </button>
              <button onClick={uploadFromPicker} className={`${primaryButton} !hidden md:!inline-flex ml-2`}>
                <Upload width={18} height={18} strokeWidth={1.8} />
                Upload
              </button>
            </div>
          </>
        )}
      </header>

      {/* Inline new folder input */}
      {showNewFolder && (
        <div className="border-b border-rule px-4 md:px-6 py-2 flex items-center gap-2 bg-surface">
          <input
            type="text"
            value={newFolderName}
            onChange={(e) => setNewFolderName(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') handleCreateDir()
              if (e.key === 'Escape') cancelNewFolder()
            }}
            className={`${field} !h-10 flex-1`}
            placeholder="Folder name"
            aria-label="Folder name"
            autoFocus
          />
          <button onClick={handleCreateDir} className={iconButton} title="Create folder" aria-label="Create folder">
            <Check width={18} height={18} strokeWidth={1.8} />
          </button>
          <button onClick={cancelNewFolder} className={iconButton} title="Cancel" aria-label="Cancel">
            <Xmark width={18} height={18} strokeWidth={1.8} />
          </button>
        </div>
      )}

      {/* File listing */}
      {isSearchActive ? (
        <div className="flex-1 overflow-y-auto">
          {searchLoading ? (
            <Loading label="Searching" fill={false} />
          ) : searchError ? (
            <p role="alert" className="py-12 text-center text-[15px] text-danger">{searchError}</p>
          ) : searchResults.length === 0 && searchQuery.length >= 2 ? (
            <p className="py-12 px-6 text-center font-display font-semibold text-[30px] leading-tight">
              No matches for “{searchQuery}”
            </p>
          ) : searchResults.length > 0 ? (
            <>
              <h2 className={`${ledgerLabel} px-4 md:px-6 py-3 border-b border-rule`}>
                Results · {searchResults.length} of {searchTotal}
              </h2>
              {searchResults.map((entry) => (
                <div key={entry.path}>
                  <FileRow
                    entry={entry}
                    onItemClick={handleNavigate}
                    onDelete={handleDelete}
                    isSelected={false}
                    selectMode={false}
                    onToggleSelect={() => {}}
                    showFullPath
                  />
                  {entry.snippet && <SearchSnippet snippet={entry.snippet} />}
                </div>
              ))}
            </>
          ) : null}
        </div>
      ) : (
        <FileList
          listing={listing}
          loading={loading}
          error={error}
          onItemClick={handleNavigate}
          onDelete={handleDelete}
          selected={selected}
          onToggleSelect={toggleSelect}
          onExtract={handleExtract}
        />
      )}

      {/* Mobile upload FAB */}
      <UploadFAB onClick={uploadFromPicker} />
    </div>
  )
}
