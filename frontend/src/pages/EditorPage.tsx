import { useState, useEffect, useCallback } from 'react'
import { useLocation, useNavigate } from 'react-router'
import { NavArrowLeft, NavArrowRight } from 'iconoir-react'
import { api, ApiClientError } from '../api/client'
import { encodeFsPath, extractFsPath } from '../lib/paths'
import { languageLabel } from '../lib/editorLanguage'
import { createSaver, editableText } from '../lib/editorText'
import Breadcrumbs from '../components/Breadcrumbs'
import CodeEditor from '../components/CodeEditor'
import Loading from '../components/Loading'
import { iconButton, ledgerLabel, primaryButton, secondaryButton, textButton } from '../lib/ui'
import type { FileInfo } from '../lib/types'

export default function EditorPage() {
  const location = useLocation()
  const navigate = useNavigate()

  // Extract file path from URL: /edit/path/to/file.txt -> "path/to/file.txt"
  const filePath = extractFsPath(location.pathname, '/edit/')

  const filename = filePath.split('/').pop() ?? ''
  const language = languageLabel(filename)

  const [originalContent, setOriginalContent] = useState('')
  const [content, setContent] = useState('')
  // The path whose text is in the editor. Only that may be saved.
  const [loadedPath, setLoadedPath] = useState<string | null>(null)
  const [loading, setLoading] = useState(true)
  const [saving, setSaving] = useState(false)
  const [saver] = useState(() => createSaver(setSaving))
  const [error, setError] = useState<string | null>(null)
  const [etag, setEtag] = useState<string | null>(null)
  // The file changed on the server since it was loaded.
  const [conflict, setConflict] = useState(false)
  const [reloadCount, setReloadCount] = useState(0)
  const [cursorPos, setCursorPos] = useState({ line: 1, col: 1 })

  const modified = content !== originalContent

  // Warn on browser navigation when modified
  useEffect(() => {
    if (!modified) return
    const handler = (e: BeforeUnloadEvent) => {
      e.preventDefault()
      e.returnValue = ' '
    }
    window.addEventListener('beforeunload', handler)
    return () => window.removeEventListener('beforeunload', handler)
  }, [modified])

  // Load file content on mount and on reload
  useEffect(() => {
    let cancelled = false
    const load = async () => {
      saver.open()
      setLoading(true)
      setError(null)
      setConflict(false)
      setLoadedPath(null)
      try {
        const info = await api.get<FileInfo & { etag?: string }>(`/api/fs/${encodeFsPath(filePath)}?content=true`)
        if (!cancelled) {
          const text = editableText(info)
          if (text === null) {
            setError('This file cannot be edited as text.')
            return
          }
          setOriginalContent(text)
          setContent(text)
          setEtag(info.etag ?? null)
          setLoadedPath(filePath)
        }
      } catch (err) {
        if (!cancelled) {
          setError(err instanceof Error ? err.message : 'Failed to load file')
        }
      } finally {
        if (!cancelled) setLoading(false)
      }
    }
    load()
    return () => { cancelled = true }
  }, [filePath, reloadCount, saver])

  // Save handler
  const save = useCallback(async (ifMatch: string | null) => {
    if (loadedPath !== filePath) return
    await saver.save(
      () => {
        setError(null)
        return api.saveText(`/api/fs/${encodeFsPath(filePath)}`, content, ifMatch)
      },
      (newEtag) => {
        setEtag(newEtag)
        setOriginalContent(content)
        setConflict(false)
      },
      (err) => {
        if (err instanceof ApiClientError && err.status === 412) setConflict(true)
        else setError(err instanceof Error ? err.message : 'Failed to save file')
      },
    )
  }, [filePath, loadedPath, content, saver])

  const handleSave = useCallback(() => save(etag), [save, etag])

  // Close handler - navigate to parent directory
  const handleClose = useCallback(() => {
    if (modified && !window.confirm('You have unsaved changes. Discard them?')) return
    const parts = filePath.split('/')
    parts.pop()
    const parentDir = encodeFsPath(parts.join('/'))
    navigate(`/browse/${parentDir}`)
  }, [filePath, navigate, modified])

  // Keyboard shortcut: Ctrl/Cmd+S to save
  useEffect(() => {
    const handler = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key === 's') {
        e.preventDefault()
        handleSave()
      }
    }
    window.addEventListener('keydown', handler)
    return () => window.removeEventListener('keydown', handler)
  }, [handleSave])

  if (loading || (!error && loadedPath !== filePath)) return <Loading />

  if (loadedPath !== filePath) {
    return (
      <div role="alert" className="flex-1 flex flex-col items-center justify-center gap-4 px-6 text-center">
        <p className="font-display font-semibold text-[30px] leading-tight">Couldn't open this file</p>
        <p className="text-danger text-[15px]">{error}</p>
        <button onClick={handleClose} className={secondaryButton}>
          Close
        </button>
      </div>
    )
  }

  return (
    <div className="flex-1 flex flex-col overflow-hidden">
      {/* Navigation header */}
      <header className="h-16 border-b border-rule flex items-center px-3 md:px-6 shrink-0 gap-3">
        <div className="hidden sm:flex items-center shrink-0">
          <button
            onClick={() => {
              if (modified && !window.confirm('You have unsaved changes. Discard them?')) return
              navigate(-1)
            }}
            className={iconButton}
            title="Back"
            aria-label="Back"
          >
            <NavArrowLeft width={20} height={20} strokeWidth={1.8} />
          </button>
          <button onClick={() => navigate(1)} className={iconButton} title="Forward" aria-label="Forward">
            <NavArrowRight width={20} height={20} strokeWidth={1.8} />
          </button>
        </div>
        <Breadcrumbs
          path={filePath}
          onNavigate={(p) => {
            if (modified && !window.confirm('You have unsaved changes. Discard them?')) return
            navigate(`/browse/${encodeFsPath(p)}`)
          }}
        />
        <div className="ml-auto flex items-center gap-2 shrink-0">
          {error && (
            <span role="alert" className="text-[13px] text-danger mr-2">
              {error}
            </span>
          )}
          <button onClick={handleClose} className={textButton}>
            Close
          </button>
          <button onClick={handleSave} disabled={saving || !modified} className={primaryButton}>
            {saving ? 'Saving…' : 'Save'}
          </button>
        </div>
      </header>

      {conflict && (
        <div role="alert" className="border-b border-rule bg-surface flex flex-wrap items-center gap-2 px-3 md:px-6 py-2 shrink-0">
          <p className="text-[13px] text-danger mr-auto">
            This file changed on the server. Your edits are not saved.
          </p>
          <button onClick={() => setReloadCount((n) => n + 1)} disabled={saving} className={textButton}>
            Reload and discard my edits
          </button>
          <button onClick={() => save(null)} disabled={saving} className={secondaryButton}>
            Overwrite
          </button>
        </div>
      )}

      {/* Editor area */}
      <div className="flex-1 flex flex-col overflow-hidden">
        <CodeEditor
          filename={filename}
          value={content}
          onChange={setContent}
          onCursorChange={setCursorPos}
        />
      </div>

      {/* Status bar */}
      <footer className="h-7 bg-surface border-t border-rule flex items-center gap-4 px-4 shrink-0">
        <span className={`${ledgerLabel} flex items-center gap-1.5`} role="status">
          <span className={`size-1.5 rounded-full ${saving || modified ? 'bg-accent' : 'bg-ok'}`} />
          {saving ? 'Saving' : modified ? 'Unsaved' : 'Saved'}
        </span>
        <span className={ledgerLabel}>UTF-8</span>
        <span className={ledgerLabel}>{language}</span>
        <span className={`${ledgerLabel} ml-auto`}>
          Ln {cursorPos.line}, Col {cursorPos.col}
        </span>
      </footer>
    </div>
  )
}
