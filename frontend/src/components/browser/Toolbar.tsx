import { useCallback, useState } from 'react'
import { useNavigate } from 'react-router'
import { Upload, Folder, FolderPlus, Refresh, Xmark, Check, NavArrowLeft, NavArrowRight, Search as SearchIcon } from 'iconoir-react'
import { encodeFsPath } from '../../lib/paths'
import type { SearchParams, SearchScope } from '../../lib/types'
import Breadcrumbs from '../Breadcrumbs'
import TagSelect from '../tags/TagSelect'
import { field, iconButton, primaryButton } from '../../lib/ui'
import type { BrowserSearch } from './useBrowserSearch'

const SEARCH_SCOPES: { value: SearchScope; label: string }[] = [
  { value: 'names', label: 'Names' },
  { value: 'content', label: 'Contents' },
  { value: 'both', label: 'Both' },
]

interface ToolbarProps {
  currentPath: string
  search: BrowserSearch
  onRefresh: () => void
  onUpload: () => void
  onUploadFolder: () => void
  /** Resolves true when the folder was created. */
  onCreateDir: (name: string) => Promise<boolean>
}

/** Header (navigation or search) and the inline new-folder row under it. */
export default function Toolbar({ currentPath, search, onRefresh, onUpload, onUploadFolder, onCreateDir }: ToolbarProps) {
  const navigate = useNavigate()

  // Inline new folder state
  const [showNewFolder, setShowNewFolder] = useState(false)
  const [newFolderName, setNewFolderName] = useState('')

  const handleCreateDir = useCallback(async () => {
    const name = newFolderName.trim()
    if (!name) return
    if (await onCreateDir(name)) {
      setShowNewFolder(false)
      setNewFolderName('')
    }
  }, [newFolderName, onCreateDir])

  const cancelNewFolder = useCallback(() => {
    setShowNewFolder(false)
    setNewFolderName('')
  }, [])

  return (
    <>
      {/* Header with breadcrumbs + action buttons */}
      <header className="h-16 border-b border-rule flex items-center px-3 md:px-6 shrink-0 gap-3">
        {search.mode ? (
          <div className="flex-1 flex items-center gap-2 min-w-0">
            <input
              type="search"
              value={search.query}
              onChange={(e) => search.changeQuery(e.target.value)}
              onKeyDown={(e) => { if (e.key === 'Escape') search.close() }}
              className={`${field} !h-10 flex-1`}
              placeholder="Search files and folders"
              aria-label="Search files and folders"
              autoFocus
            />
            <div className="hidden sm:flex items-center shrink-0 h-10 p-0.5 gap-0.5 rounded-[10px] bg-raised">
              {SEARCH_SCOPES.map(({ value, label }) => (
                <button
                  key={value}
                  onClick={() => search.changeScope(value)}
                  aria-pressed={search.scope === value}
                  className={`h-9 px-3 rounded-[7px] text-[13px] font-semibold transition ${
                    search.scope === value ? 'bg-surface text-accent' : 'text-ink-2 hover:text-ink'
                  }`}
                  title={`Search ${label.toLowerCase()}`}
                >
                  {label}
                </button>
              ))}
            </div>
            <select
              value={search.type || ''}
              onChange={(e) => search.changeType((e.target.value || undefined) as SearchParams['type'])}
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
            <TagSelect
              value={search.tag}
              onChange={search.changeTag}
              className={`${field} !h-10 !w-auto !px-2 text-[13px] min-w-0 max-w-32`}
            />
            <button onClick={search.close} className={iconButton} title="Close search" aria-label="Close search">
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
              <button onClick={search.open} className={iconButton} title="Search (Ctrl+F)" aria-label="Search">
                <SearchIcon width={20} height={20} strokeWidth={1.8} />
              </button>
              <button onClick={onRefresh} className={iconButton} title="Refresh" aria-label="Refresh">
                <Refresh width={20} height={20} strokeWidth={1.8} />
              </button>
              <button onClick={() => setShowNewFolder(true)} className={iconButton} title="New folder" aria-label="New folder">
                <FolderPlus width={20} height={20} strokeWidth={1.8} />
              </button>
              <button onClick={onUploadFolder} className={`${iconButton} !hidden md:!inline-flex`} title="Upload folder" aria-label="Upload folder">
                <Folder width={20} height={20} strokeWidth={1.8} />
              </button>
              <button onClick={onUpload} className={`${primaryButton} !hidden md:!inline-flex ml-2`}>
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
    </>
  )
}
