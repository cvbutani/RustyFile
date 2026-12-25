import { useState, useEffect, useCallback } from 'react'
import { useLocation, useNavigate } from 'react-router'
import { NavArrowLeft, NavArrowRight } from 'iconoir-react'
import { api } from '../api/client'
import { encodeFsPath, extractFsPath } from '../lib/paths'
import { languageLabel } from '../lib/editorLanguage'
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
  const [loading, setLoading] = useState(true)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string | null>(null)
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

  // Load file content on mount
  useEffect(() => {
    let cancelled = false
    const load = async () => {
      setLoading(true)
      setError(null)
      try {
        const info = await api.get<FileInfo>(`/api/fs/${encodeFsPath(filePath)}?content=true`)
        if (!cancelled) {
          const text = info.content ?? ''
          setOriginalContent(text)
          setContent(text)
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
  }, [filePath])

  // Save handler
  const handleSave = useCallback(async () => {
    if (saving) return
    setSaving(true)
    try {
      await api.put(`/api/fs/${encodeFsPath(filePath)}`, content, true)
      setOriginalContent(content)
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to save file')
    } finally {
      setSaving(false)
    }
  }, [filePath, content, saving])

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

  if (loading) return <Loading />

  if (error && !content && !originalContent) {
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
