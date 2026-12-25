import { useState, useCallback, useEffect, useRef } from 'react'
import * as tus from 'tus-js-client'
import { api, ApiClientError } from '../api/client'
import { encodeFsPath } from '../lib/paths'
import {
  isNameConflict,
  progressPercent,
  startOrResume,
  uploadOptions,
  type Conflict,
} from '../lib/upload'
import { conflictAction, createFolders, joinPath, type UploadTree } from '../lib/uploadTree'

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

interface UseTusUploadOptions {
  currentPath: string
  maxConcurrent?: number
  onAllComplete: () => void
}

export function useTusUpload({
  currentPath,
  maxConcurrent = 3,
  onAllComplete,
}: UseTusUploadOptions) {
  const [items, setItems] = useState<UploadItem[]>([])
  const internalRef = useRef<Map<string, InternalItem>>(new Map())
  const activeCountRef = useRef(0)
  const queueRef = useRef<string[]>([])
  const syncTimerRef = useRef<number | null>(null)
  /** Drops and picks still being read, or whose folders are still being made. */
  const preparingRef = useRef(0)
  const [preparing, setPreparing] = useState(0)
  const [problem, setProblem] = useState<string | null>(null)

  // Store currentPath and onAllComplete in refs so callbacks always see latest values
  const currentPathRef = useRef(currentPath)
  const onAllCompleteRef = useRef(onAllComplete)
  const maxConcurrentRef = useRef(maxConcurrent)
  useEffect(() => {
    currentPathRef.current = currentPath
    onAllCompleteRef.current = onAllComplete
    maxConcurrentRef.current = maxConcurrent
  }, [currentPath, onAllComplete, maxConcurrent])

  const toPublic = (item: InternalItem): UploadItem => ({
    folder: item.folder,
    inBatch: item.inBatch,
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
          const action =
            'originalResponse' in err && isNameConflict(err)
              ? conflictAction(current.batch.policy, current.conflict ?? 'replace')
              : 'error'
          if (action === 'ask') current.status = 'conflict'
          else if (action === 'skip') current.status = 'skipped'
          else if (action === 'retry') retryAs(current, current.batch.policy!)
          else {
            current.status = 'error'
            current.error = err.message || 'Upload failed'
          }
          syncState()
          processQueueRef.current()
          checkAllComplete()
        },
      })

      item.tusUpload = startOrResume(item.tusUpload, createUpload)
    },
    [syncState, checkAllComplete, retryAs],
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
    (tree: UploadTree, target: string) => {
      const map = internalRef.current
      const batch: Batch = { policy: null }
      for (const { file, dir } of tree.files) {
        const id = `${Date.now()}-${Math.random().toString(36).slice(2, 9)}`
        map.set(id, {
          id,
          name: joinPath(dir, file.name),
          size: file.size,
          progress: 0,
          speed: 0,
          status: 'queued',
          file,
          folder: joinPath(target, dir),
          inBatch: tree.files.length > 1,
          batch,
          tusUpload: null,
          startedAt: 0,
          bytesAtStart: null,
        })
        queueRef.current.push(id)
      }
      syncState()
      processQueue()
    },
    [syncState, processQueue],
  )

  /**
   * Uploads a drop or a pick into the folder open now, however long reading it
   * takes. Folders are made first, which also keeps the empty ones.
   */
  const addTree = useCallback(
    async (source: UploadTree | Promise<UploadTree>) => {
      const target = currentPathRef.current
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
        addFiles(tree, target)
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
