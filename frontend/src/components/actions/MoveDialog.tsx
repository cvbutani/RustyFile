import { useCallback, useEffect, useRef, useState } from 'react'
import { Folder, NavArrowRight } from 'iconoir-react'
import { api } from '../../api/client'
import type { ActionDialogProps } from '../../lib/fileActions'
import {
  copyBlocker,
  joinPath,
  moveBlocker,
  parentPath,
  transferEntries,
  type TransferResult,
} from '../../lib/move'
import { MAY_BE_RUNNING } from '../../lib/bulkOps'
import { encodeFsPath } from '../../lib/paths'
import type { DirListing, FileEntry } from '../../lib/types'
import { ledgerLabel, primaryButton, secondaryButton, textButton } from '../../lib/ui'
import Breadcrumbs from '../Breadcrumbs'
import Modal from './Modal'
import { canReplace } from './renameApi'
import { transferPaths, type TransferMode } from './transferApi'
import { useMounted } from './useMounted'

interface Loaded {
  folder: string
  folders: FileEntry[]
  truncated: boolean
  error: string | null
}

/** Name clashes waiting for the user's decision. */
interface Conflict {
  taken: FileEntry[]
  /** The ones in `taken` that are files over files. */
  replaceable: FileEntry[]
  failed: TransferResult['failed']
  done: number
}

const WORDS = {
  move: { verb: 'Move', past: 'Moved', infinitive: 'move', busy: 'Moving…', block: moveBlocker },
  copy: { verb: 'Copy', past: 'Copied', infinitive: 'copy', busy: 'Copying…', block: copyBlocker },
}

const count = (n: number) => `${n} ${n === 1 ? 'item' : 'items'}`

const clash = (entry: FileEntry) => ({ entry, reason: 'the name is already taken there' })

export default function MoveDialog(props: ActionDialogProps) {
  return <TransferDialog mode="move" {...props} />
}

/** Picks a folder, then moves or copies the entries into it. */
export function TransferDialog({ mode, entries, ctx, onClose }: ActionDialogProps & { mode: TransferMode }) {
  const words = WORDS[mode]
  // Start where the items are, which also covers a single search result.
  const [folder, setFolder] = useState(() => parentPath(entries[0].path))
  const [loaded, setLoaded] = useState<Loaded | null>(null)
  const [busy, setBusy] = useState(false)
  const [conflict, setConflict] = useState<Conflict | null>(null)
  const listRef = useRef<HTMLDivElement>(null)
  const mounted = useMounted()
  // The question on screen, until it is answered.
  const unanswered = useRef<Conflict | null>(null)

  const describe = useCallback(
    (failed: TransferResult['failed']) =>
      `Could not ${words.infinitive} ${count(failed.length)}: ${failed.map((f) => `${f.entry.name} (${f.reason})`).join('; ')}`,
    [words],
  )

  // A change of folder closes the dialog without an answer: say what was left out.
  useEffect(
    () => () => {
      const open = unanswered.current
      if (open) ctx.reportError(describe([...open.failed, ...open.taken.map(clash)]))
    },
    [ctx, describe],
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
  const blocker = words.block(entries, folder)
  const target = folder || 'the root folder'

  const open = (path: string) => {
    setFolder(path)
    // The button just pressed is about to go away.
    listRef.current?.focus()
  }

  const finish = (done: number, failed: TransferResult['failed']) => {
    if (failed.length > 0) ctx.reportError(describe(failed))
    else if (done > 0) ctx.reportNotice(`${words.past} ${count(done)} to ${target}`)
    if (mounted.current) onClose()
  }

  const settle = () => {
    // After a change of folder, the selection belongs to the new one.
    if (mounted.current) ctx.clearSelection()
    void ctx.refresh()
  }

  const send = (items: FileEntry[], conflict: 'fail' | 'replace' | 'rename') =>
    transferEntries(items, (paths) => transferPaths(mode, paths, folder, conflict))

  const transfer = async () => {
    setBusy(true)
    // What is already in the folder stays put when moving, and is duplicated when copying.
    const inside = entries.filter((e) => parentPath(e.path) === folder)
    const result = await send(
      entries.filter((e) => parentPath(e.path) !== folder),
      'fail',
    )
    // The server may still be busy with the first request: start nothing else.
    const busyStill = result.failed.some((f) => f.reason === MAY_BE_RUNNING)
    const duplicated = await send(mode === 'copy' && !busyStill ? inside : [], 'rename')
    const done = result.done.length + duplicated.done.length
    const failed = [
      ...result.failed,
      ...duplicated.failed,
      ...duplicated.conflicts.map(clash),
      ...(mode === 'copy' && busyStill ? inside.map((entry) => ({ entry, reason: 'not sent' })) : []),
    ]
    const replaceable: FileEntry[] = []
    for (const entry of result.conflicts) {
      if (await canReplace(entry, joinPath(folder, entry.name))) replaceable.push(entry)
    }
    settle()
    const taken = result.conflicts
    if (taken.length === 0) return finish(done, failed)
    if (!mounted.current) return finish(done, [...failed, ...taken.map(clash)])
    // Reported now too, so that nothing is lost if the view changes during the question.
    if (failed.length > 0) ctx.reportError(describe(failed))
    setBusy(false)
    unanswered.current = { taken, replaceable, failed, done }
    setConflict(unanswered.current)
  }

  const resolve = async ({ taken, replaceable, failed, done }: Conflict, choice: 'replace' | 'rename') => {
    unanswered.current = null
    setBusy(true)
    const items = choice === 'replace' ? replaceable : taken
    const result = await send(items, choice)
    settle()
    finish(done + result.done.length, [
      ...failed,
      ...result.failed,
      ...result.conflicts.map(clash),
      ...taken.filter((e) => !items.includes(e)).map(clash),
    ])
  }

  const dismiss = () => {
    if (busy) return
    unanswered.current = null
    if (conflict) finish(conflict.done, conflict.failed)
    else onClose()
  }

  const title = `${words.verb} ${entries.length === 1 ? entries[0].name : count(entries.length)}`

  if (conflict) {
    const replaces = conflict.replaceable.length
    return (
      <Modal title={title} onDismiss={dismiss}>
        <p role="alert" className="text-[15px] break-words">
          {conflict.taken.length === 1 ? 'This name is' : 'These names are'} already taken in {target}.
          {replaces > 0 && ' A replaced file stays in its version history.'}
        </p>
        <ul className="min-h-0 overflow-y-auto font-mono text-[13px] break-all">
          {conflict.taken.map((entry) => (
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
            onClick={() => void resolve(conflict, 'rename')}
            className={secondaryButton}
          >
            Keep both
          </button>
          {replaces > 0 && (
            <button
              type="button"
              disabled={busy}
              onClick={() => void resolve(conflict, 'replace')}
              className={`${primaryButton} !bg-danger`}
            >
              {replaces === conflict.taken.length ? 'Replace' : `Replace ${count(replaces)}`}
            </button>
          )}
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
        {blocker ?? `${words.verb} to ${target}`}
      </p>
      <div className="flex justify-end gap-2">
        <button type="button" disabled={busy} onClick={onClose} className={secondaryButton}>
          Cancel
        </button>
        <button
          type="button"
          disabled={busy || blocker !== null || !listing || listing.error !== null}
          onClick={() => void transfer()}
          className={primaryButton}
        >
          {busy ? words.busy : `${words.verb} here`}
        </button>
      </div>
    </Modal>
  )
}
