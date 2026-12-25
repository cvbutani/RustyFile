import { useState, useCallback, useEffect, useRef } from 'react'
import * as tus from 'tus-js-client'
import { api, ApiClientError } from '../api/client'
import { encodeFsPath } from '../lib/paths'
import {
  hasUnfinishedUploads,
  isNameConflict,
  progressPercent,
  startOrResume,
  uploadOptions,
  type Conflict,
} from '../lib/upload'
import {
  conflictAction,
  createFolders,
  isUnder,
  joinPath,
  type UploadTree,
} from '../lib/uploadTree'

export interface UploadItem {
  id: string
  name: string
  size: number
  progress: number
  speed: number
  status: 'queued' | 'uploading' | 'complete' | 'error' | 'paused' | 'conflict' | 'skipped'
  error?: string
  /** Where the file is going. */
  folder: string
  /** Other files were added with it, so one answer can cover their conflicts. */
  inBatch: boolean
  /** Order in which conflicts came up. */
  askedAt?: number
  /** The taken name is a folder, which cannot be replaced. */
  takenByFolder?: boolean
}

/** Files added together. `policy` is the "apply to all" answer. */
interface Batch {
  policy: Conflict | null
}

interface InternalItem extends UploadItem {
  file: File
  batch: Batch
  /** Conflict mode of the current tus upload. */
  conflict?: Conflict
  tusUpload: tus.Upload | null
  startedAt: number
  /** Speed baseline: bytes at the first progress event since (re)start. */
  bytesAtStart: number | null
}

const SYNC_INTERVAL_MS = 100

/** Creates one folder; one that already exists is merged into. */
async function createFolder(path: string): Promise<void> {
  const url = `/api/fs/${encodeFsPath(path)}`
  try {
    await api.post(url, { type: 'directory' })
  } catch (err) {
    if (!(err instanceof ApiClientError && err.status === 409)) throw err
    // The same answer when a file has the name.
    const info = await api.get<{ items?: unknown }>(`${url}?limit=1`)
    if (!info.items) throw err
  }
}

async function isFolder(path: string): Promise<boolean> {
  try {
    const info = await api.get<{ items?: unknown }>(`/api/fs/${encodeFsPath(path)}?limit=1`)
    return !!info.items
  } catch {
    return false
  }
}

export type AddTree = (source: UploadTree | Promise<UploadTree>, target: string) => Promise<void>

interface UseTusUploadOptions {
  maxConcurrent?: number
  onAllComplete: () => void
}

export function useTusUpload({
  maxConcurrent = 3,
  onAllComplete,
}: UseTusUploadOptions) {
  const [items, setItems] = useState<UploadItem[]>([])
  const internalRef = useRef<Map<string, InternalItem>>(new Map())
  const activeCountRef = useRef(0)
  const askedRef = useRef(0)
  const queueRef = useRef<string[]>([])
  const syncTimerRef = useRef<number | null>(null)
  /** Drops and picks still being read, or whose folders are still being made. */
  const preparingRef = useRef(0)
  const [preparing, setPreparing] = useState(0)
  const [problem, setProblem] = useState<string | null>(null)

  // Store onAllComplete in a ref so callbacks always see the latest value
  const onAllCompleteRef = useRef(onAllComplete)
  const maxConcurrentRef = useRef(maxConcurrent)
  useEffect(() => {
    onAllCompleteRef.current = onAllComplete
    maxConcurrentRef.current = maxConcurrent
  }, [onAllComplete, maxConcurrent])

  const toPublic = (item: InternalItem): UploadItem => ({
    folder: item.folder,
    inBatch: item.inBatch,
    askedAt: item.askedAt,
    takenByFolder: item.takenByFolder,
    id: item.id,
    name: item.name,
    size: item.size,
    progress: item.progress,
    speed: item.speed,
    status: item.status,
    error: item.error,
  })

  // Coalesced: a large tree would otherwise re-render on every progress event.
  const syncState = useCallback(() => {
    syncTimerRef.current ??= window.setTimeout(() => {
      syncTimerRef.current = null
      setItems(Array.from(internalRef.current.values(), toPublic))
    }, SYNC_INTERVAL_MS)
  }, [])

  const checkAllComplete = useCallback(() => {
    const map = internalRef.current
    if (preparingRef.current > 0) return
    for (const { status } of map.values()) {
      if (status !== 'complete' && status !== 'error' && status !== 'skipped') return
    }
    onAllCompleteRef.current()
  }, [])

  // Use a ref for processQueue/startUpload to break circular dependency
  const processQueueRef = useRef<() => void>(() => {})

  /** Sends a refused upload again, from the start, in the chosen mode. */
  const retryAs = useCallback((item: InternalItem, mode: Conflict) => {
    // Also frees what the server staged for the refused one.
    item.tusUpload?.abort(true).catch(() => {})
    item.tusUpload = null
    item.conflict = mode
    item.status = 'queued'
    item.progress = 0
    item.error = undefined
    queueRef.current.push(item.id)
  }, [])

  /** Answers a refused name from the batch's policy, or asks. */
  const settleConflict = useCallback(
    (item: InternalItem, folderTaken: boolean) => {
      const policy = item.batch.policy
      item.takenByFolder = folderTaken
      const action = conflictAction(policy, item.conflict ?? 'replace', folderTaken)
      if (action === 'retry') retryAs(item, policy!)
      else if (action === 'skip') item.status = 'skipped'
      else if (action === 'ask') {
        item.status = 'conflict'
        item.askedAt = ++askedRef.current
      } else item.status = 'error'
    },
    [retryAs],
  )

  const startUpload = useCallback(
    (id: string) => {
      const map = internalRef.current
      const item = map.get(id)
      if (!item) return

      item.status = 'uploading'
      item.startedAt = Date.now()
      item.bytesAtStart = null
      activeCountRef.current++
      syncState()

      if (!item.tusUpload) item.conflict ??= item.batch.policy ?? 'fail'
      const createUpload = () => new tus.Upload(item.file, {
        ...uploadOptions(item.folder, item.file.name, item.conflict),
        onProgress: (bytesUploaded: number, bytesTotal: number) => {
          const current = map.get(id)
          if (!current) return
          current.progress = progressPercent(bytesUploaded, bytesTotal)
          current.bytesAtStart ??= bytesUploaded
          const elapsed = (Date.now() - current.startedAt) / 1000
          current.speed =
            elapsed > 0 ? (bytesUploaded - current.bytesAtStart) / elapsed : 0
          syncState()
        },
        onSuccess: () => {
          const current = map.get(id)
          if (!current) return
          current.status = 'complete'
          current.progress = 100
          current.speed = 0
          activeCountRef.current--
          syncState()
          processQueueRef.current()
          checkAllComplete()
        },
        onError: (err: Error | tus.DetailedError) => {
          const current = map.get(id)
          if (!current) return
          current.speed = 0
          activeCountRef.current--
          current.error = err.message || 'Upload failed'
          if ('originalResponse' in err && isNameConflict(err) && current.conflict === 'fail') {
            // Holds no slot and is not in the queue while the name is looked up.
            current.status = 'queued'
            void isFolder(joinPath(current.folder, current.file.name)).then((folderTaken) => {
              settleConflict(current, folderTaken)
              syncState()
              processQueueRef.current()
              checkAllComplete()
            })
          } else {
            current.status = 'error'
          }
          syncState()
          processQueueRef.current()
          checkAllComplete()
        },
      })

      item.tusUpload = startOrResume(item.tusUpload, createUpload)
    },
    [syncState, checkAllComplete, settleConflict],
  )

  // Keep startUpload ref current for processQueue
  const startUploadRef = useRef(startUpload)
  useEffect(() => {
    startUploadRef.current = startUpload
  }, [startUpload])

  const processQueue = useCallback(() => {
    const queue = queueRef.current
    while (activeCountRef.current < maxConcurrentRef.current && queue.length > 0) {
      const id = queue.shift()!
      if (internalRef.current.get(id)?.status === 'queued') startUploadRef.current(id)
    }
  }, [])

  // Keep processQueue ref current for tus callbacks
  useEffect(() => {
    processQueueRef.current = processQueue
  }, [processQueue])

  const addFiles = useCallback(
    (tree: UploadTree, target: string, failedFolders: string[]) => {
      const map = internalRef.current
      const batch: Batch = { policy: null }
      for (const { file, dir } of tree.files) {
        const id = `${Date.now()}-${Math.random().toString(36).slice(2, 9)}`
        const folder = joinPath(target, dir)
        const blocked = isUnder(folder, failedFolders)
        map.set(id, {
          id,
          name: joinPath(dir, file.name),
          size: file.size,
          progress: 0,
          speed: 0,
          status: blocked ? 'error' : 'queued',
          error: blocked ? 'Its folder could not be created' : undefined,
          file,
          folder,
          inBatch: tree.files.length > 1,
          batch,
          tusUpload: null,
          startedAt: 0,
          bytesAtStart: null,
        })
        if (!blocked) queueRef.current.push(id)
      }
      syncState()
      processQueue()
    },
    [syncState, processQueue],
  )

  /**
   * Uploads a drop or a pick into `target`, the folder open when it was made. Folders are made first, which also keeps the empty ones.
   */
  const addTree = useCallback<AddTree>(
    async (source: UploadTree | Promise<UploadTree>, target: string) => {
      setPreparing(++preparingRef.current)
      const problems: string[] = []
      try {
        const tree = await source
        if (tree.unreadable > 0) problems.push(`${tree.unreadable} item(s) could not be read`)
        const failed = await createFolders(
          tree.dirs.map((dir) => joinPath(target, dir)),
          // The open folder and its parents exist already.
          (path) => (`${target}/`.startsWith(`${path}/`) ? Promise.resolve() : createFolder(path)),
          maxConcurrentRef.current,
        )
        if (failed.length > 0) {
          problems.push(`${failed.length} folder(s) could not be created, first: /${failed[0]}`)
        }
        addFiles(tree, target, failed)
      } catch (err) {
        problems.push(err instanceof Error ? err.message : 'Upload failed')
      } finally {
        setPreparing(--preparingRef.current)
        if (problems.length > 0) setProblem(problems.join('. '))
        checkAllComplete()
      }
    },
    [addFiles, checkAllComplete],
  )

  const resolveConflict = useCallback(
    (id: string, choice: Conflict, applyToAll: boolean) => {
      const item = internalRef.current.get(id)
      if (!item || item.status !== 'conflict') return
      if (applyToAll) item.batch.policy = choice
      const answered = applyToAll
        ? Array.from(internalRef.current.values()).filter(
            (i) => i.batch === item.batch && i.status === 'conflict',
          )
        : [item]
      for (const each of answered) {
        // Stays open, to be asked again without "Replace".
        if (choice === 'replace' && each.takenByFolder) continue
        if (choice === 'fail') each.status = 'skipped'
        else retryAs(each, choice)
      }
      syncState()
      processQueue()
      checkAllComplete()
    },
    [syncState, processQueue, checkAllComplete, retryAs],
  )

  const pauseUpload = useCallback(
    (id: string) => {
      const map = internalRef.current
      const item = map.get(id)
      if (!item || item.status !== 'uploading') return
      item.tusUpload?.abort()
      item.status = 'paused'
      item.speed = 0
      activeCountRef.current--
      syncState()
      processQueue()
    },
    [syncState, processQueue],
  )

  const resumeUpload = useCallback(
    (id: string) => {
      const map = internalRef.current
      const item = map.get(id)
      if (!item || item.status !== 'paused') return
      item.status = 'queued'
      item.speed = 0
      // Ahead of the files that have not started.
      queueRef.current.unshift(id)
      syncState()
      processQueue()
    },
    [syncState, processQueue],
  )

  const clearCompleted = useCallback(() => {
    const map = internalRef.current
    for (const [id, item] of map) {
      if (item.status === 'complete' || item.status === 'error' || item.status === 'skipped') {
        map.delete(id)
      }
    }
    setProblem(null)
    syncState()
  }, [syncState])

  const hasActive = items.some(
    (i) => i.status === 'uploading' || i.status === 'queued',
  )

  // Reloading or closing drops the queue, so the browser asks first.
  const unfinished = hasUnfinishedUploads(items, preparing > 0)
  useEffect(() => {
    if (!unfinished) return
    const warn = (e: BeforeUnloadEvent) => {
      e.preventDefault()
      e.returnValue = true // Older browsers ignore preventDefault here.
    }
    window.addEventListener('beforeunload', warn)
    return () => window.removeEventListener('beforeunload', warn)
  }, [unfinished])

  return {
    items,
    hasActive,
    preparing: preparing > 0,
    problem,
    addTree,
    pauseUpload,
    resumeUpload,
    resolveConflict,
    clearCompleted,
  }
}
