import { useEffect, useRef, useState } from 'react'
import { Folder, NavArrowRight } from 'iconoir-react'
import { api } from '../../api/client'
import type { ActionDialogProps } from '../../lib/fileActions'
import { joinPath, moveBlocker, moveEntries, parentPath, type MoveResult } from '../../lib/move'
import { encodeFsPath } from '../../lib/paths'
import type { DirListing, FileEntry } from '../../lib/types'
import { ledgerLabel, primaryButton, secondaryButton, textButton } from '../../lib/ui'
import Breadcrumbs from '../Breadcrumbs'
import Modal from './Modal'
import { canReplace, renamePath } from './renameApi'
import { useMounted } from './useMounted'

interface Loaded {
  folder: string
  folders: FileEntry[]
  truncated: boolean
  error: string | null
}

/** Name clashes waiting for the user's decision. */
interface Conflict {
  replaceable: FileEntry[]
  failed: MoveResult['failed']
  moved: number
}

const count = (n: number) => `${n} ${n === 1 ? 'item' : 'items'}`

const clash = (entry: FileEntry) => ({ entry, reason: 'the name is already taken there' })

const describe = (failed: MoveResult['failed']) =>
  `Could not move ${count(failed.length)}: ${failed.map((f) => `${f.entry.name} (${f.reason})`).join('; ')}`

export default function MoveDialog({ entries, ctx, onClose }: ActionDialogProps) {
  // Start where the items are, which also covers a single search result.
  const [folder, setFolder] = useState(() => parentPath(entries[0].path))
  const [loaded, setLoaded] = useState<Loaded | null>(null)
  const [busy, setBusy] = useState(false)
  const [conflict, setConflict] = useState<Conflict | null>(null)
  const listRef = useRef<HTMLDivElement>(null)
  const mounted = useMounted()
  // The question on screen, until it is answered.
  const unanswered = useRef<Conflict | null>(null)

  // A change of folder closes the dialog without an answer: say what was not moved.
  useEffect(
    () => () => {
      const open = unanswered.current
      if (open) ctx.reportError(describe([...open.failed, ...open.replaceable.map(clash)]))
    },
    [ctx],
  )

  useEffect(() => {
    const controller = new AbortController()
    api
      .get<DirListing>(`/api/fs/${encodeFsPath(folder)}`, controller.signal)
      .then((res) => {
        setLoaded({ folder, folders: res.items.filter((e) => e.is_dir), truncated: !!res.truncated, error: null })
      })
      .catch((err: unknown) => {
        if (controller.signal.aborted) return
        const error = err instanceof Error ? err.message : 'Failed to load folders'
        setLoaded({ folder, folders: [], truncated: false, error })
      })
    return () => controller.abort()
  }, [folder])

  const listing = loaded?.folder === folder ? loaded : null
  const blocker = moveBlocker(entries, folder)
  const target = folder || 'the root folder'

  const open = (path: string) => {
    setFolder(path)
    // The button just pressed is about to go away.
    listRef.current?.focus()
  }

  const finish = (moved: number, failed: MoveResult['failed']) => {
    if (failed.length > 0) ctx.reportError(describe(failed))
    else if (moved > 0) ctx.reportNotice(`Moved ${count(moved)} to ${target}`)
    if (mounted.current) onClose()
  }

  const settle = () => {
    // After a change of folder, the selection belongs to the new one.
    if (mounted.current) ctx.clearSelection()
    void ctx.refresh()
  }

  const move = async () => {
    setBusy(true)
    const result = await moveEntries(entries, folder, renamePath)
    const replaceable: FileEntry[] = []
    const failed = [...result.failed]
    for (const entry of result.conflicts) {
      if (await canReplace(entry, joinPath(folder, entry.name))) replaceable.push(entry)
      else failed.push(clash(entry))
    }
    settle()
    if (replaceable.length === 0) return finish(result.moved.length, failed)
    if (!mounted.current) {
      return finish(result.moved.length, [...failed, ...replaceable.map(clash)])
    }
    // Reported now too, so that nothing is lost if the view changes during the question.
    if (failed.length > 0) ctx.reportError(describe(failed))
    setBusy(false)
    unanswered.current = { replaceable, failed, moved: result.moved.length }
    setConflict(unanswered.current)
  }

  const replace = async ({ replaceable, failed, moved }: Conflict) => {
    unanswered.current = null
    setBusy(true)
    const result = await moveEntries(replaceable, folder, renamePath, true)
    settle()
    finish(moved + result.moved.length, [...failed, ...result.failed])
  }

  const dismiss = () => {
    if (busy) return
    unanswered.current = null
    if (conflict) finish(conflict.moved, conflict.failed)
    else onClose()
  }

  const title = entries.length === 1 ? `Move ${entries[0].name}` : `Move ${count(entries.length)}`

  if (conflict) {
    return (
      <Modal title={title} onDismiss={dismiss}>
        <p role="alert" className="text-[15px] break-words">
          {conflict.replaceable.length === 1 ? 'This file already exists' : 'These files already exist'} in {target}.
          Replacing cannot be undone.
        </p>
        <ul className="min-h-0 overflow-y-auto font-mono text-[13px] break-all">
          {conflict.replaceable.map((entry) => (
            <li key={entry.path}>{entry.name}</li>
          ))}
        </ul>
        {conflict.failed.length > 0 && (
          <p className="text-[14px] text-danger break-words">{describe(conflict.failed)}</p>
        )}
        <div key="conflict" className="flex flex-wrap justify-end gap-2">
          <button type="button" autoFocus disabled={busy} onClick={dismiss} className={textButton}>
            Skip
          </button>
          <button
            type="button"
            disabled={busy}
            onClick={() => void replace(conflict)}
            className={`${primaryButton} !bg-danger`}
          >
            {busy ? 'Replacing…' : 'Replace'}
          </button>
        </div>
      </Modal>
    )
  }

  return (
    <Modal title={title} onDismiss={dismiss}>
      <Breadcrumbs path={folder} onNavigate={(path) => !busy && open(path)} />
      <div
        ref={listRef}
        tabIndex={-1}
        data-autofocus
        aria-label={`Folders in ${target}`}
        aria-busy={!listing}
        role="group"
        className="h-64 min-h-0 overflow-y-auto rounded-[10px] border border-rule"
      >
        {!listing ? (
          <p role="status" className={`${ledgerLabel} p-4`}>
            Loading…
          </p>
        ) : listing.error ? (
          <p role="alert" className="p-4 text-[14px] text-danger">
            {listing.error}
          </p>
        ) : listing.folders.length === 0 ? (
          <p className="p-4 text-[14px] text-ink-2">No folders here</p>
        ) : (
          listing.folders.map((dir) => (
            <button
              key={dir.path}
              type="button"
              // A folder being moved cannot be opened as a destination.
              disabled={busy || entries.some((e) => e.path === dir.path)}
              onClick={() => open(dir.path)}
              className="w-full flex items-center gap-3 min-h-11 px-3 py-2 text-left text-[15px] border-b border-rule hover:bg-raised disabled:opacity-40 disabled:pointer-events-none"
            >
              <Folder width={18} height={18} strokeWidth={1.8} className="shrink-0" />
              <span className="flex-1 min-w-0 truncate">{dir.name}</span>
              <NavArrowRight width={18} height={18} strokeWidth={1.8} className="shrink-0 text-ink-3" />
            </button>
          ))
        )}
        {listing?.truncated && <p className="p-3 text-[13px] text-ink-2">Not all folders are shown.</p>}
      </div>
      <p className="text-[14px] text-ink-2 break-words" role="status">
        {blocker ?? `Move to ${target}`}
      </p>
      <div className="flex justify-end gap-2">
        <button type="button" disabled={busy} onClick={onClose} className={secondaryButton}>
          Cancel
        </button>
        <button
          type="button"
          disabled={busy || blocker !== null || !listing || listing.error !== null}
          onClick={() => void move()}
          className={primaryButton}
        >
          {busy ? 'Moving…' : 'Move here'}
        </button>
      </div>
    </Modal>
  )
}
