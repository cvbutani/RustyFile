// Folder upload logic kept free of React so `node --test` can load it.
import type { Conflict } from './upload.ts'

export interface TreeFile {
  file: File
  /** Folder of the file inside what was picked; '' for a loose file. */
  dir: string
}

export interface UploadTree {
  files: TreeFile[]
  /** Every picked folder, so that empty ones are created too. */
  dirs: string[]
  /** Entries the browser could not read. */
  unreadable: number
}

/** The parts of the File and Directory Entries API used here. */
interface Entry {
  isDirectory: boolean
  name: string
  file?: (ok: (file: File) => void, fail: (error: unknown) => void) => void
  createReader?: () => {
    readEntries(ok: (entries: Entry[]) => void, fail: (error: unknown) => void): void
  }
}

interface DropData {
  files: ArrayLike<File>
  items?: ArrayLike<{
    kind: string
    webkitGetAsEntry?: () => unknown
    getAsFile(): File | null
  }>
}

export function joinPath(folder: string, name: string): string {
  if (!folder) return name
  return name ? `${folder}/${name}` : folder
}

/**
 * The files and folders of a drop. Call during the drop event: the entries are
 * taken before the first await, after which the browser empties the data. A
 * folder is never taken as a File, which the server would store as empty.
 */
export function droppedTree(data: DropData): Promise<UploadTree> {
  const tree: UploadTree = { files: [], dirs: [], unreadable: 0 }
  const entries: Entry[] = []
  if (data.items?.length) {
    for (const item of Array.from(data.items)) {
      if (item.kind !== 'file') continue
      const entry = item.webkitGetAsEntry?.() as Entry | null | undefined
      if (entry) {
        entries.push(entry)
        continue
      }
      const file = item.getAsFile()
      if (file) tree.files.push({ file, dir: '' })
    }
  } else {
    for (const file of Array.from(data.files)) tree.files.push({ file, dir: '' })
  }
  return walk(entries, '', tree).then(() => tree)
}

async function walk(entries: Entry[], dir: string, tree: UploadTree): Promise<void> {
  for (const entry of entries) {
    try {
      if (!entry.isDirectory) {
        const file = await new Promise<File>((ok, fail) => entry.file!(ok, fail))
        tree.files.push({ file, dir })
        continue
      }
      const path = joinPath(dir, entry.name)
      tree.dirs.push(path)
      const reader = entry.createReader!()
      // One call returns at most 100 entries; an empty batch ends the folder.
      for (;;) {
        const batch = await new Promise<Entry[]>((ok, fail) => reader.readEntries(ok, fail))
        if (batch.length === 0) break
        await walk(batch, path, tree)
      }
    } catch {
      tree.unreadable++
    }
  }
}

/** Picker files. A folder picker reports no empty folders. */
export function treeFromFiles(files: File[]): UploadTree {
  const dirs = new Set<string>()
  const picked = files.map((file) => {
    const path = file.webkitRelativePath ?? ''
    const dir = path.slice(0, Math.max(0, path.lastIndexOf('/')))
    if (dir) dirs.add(dir)
    return { file, dir }
  })
  return { files: picked, dirs: [...dirs], unreadable: 0 }
}

/** Folders and their ancestors, grouped by depth so parents are made first. */
export function folderLevels(dirs: string[]): string[][] {
  const levels: Set<string>[] = []
  for (const dir of dirs) {
    const parts = dir.split('/')
    parts.forEach((_, depth) => {
      ;(levels[depth] ??= new Set()).add(parts.slice(0, depth + 1).join('/'))
    })
  }
  return levels.map((level) => [...level].sort())
}

/** Creates the folders, `concurrency` at a time, and returns those that failed. */
export async function createFolders(
  dirs: string[],
  create: (path: string) => Promise<void>,
  concurrency: number,
): Promise<string[]> {
  const failed: string[] = []
  for (const level of folderLevels(dirs)) {
    let next = 0
    const worker = async () => {
      while (next < level.length) {
        const path = level[next++]
        await create(path).catch(() => failed.push(path))
      }
    }
    await Promise.all(Array.from({ length: Math.min(concurrency, level.length) }, worker))
  }
  return failed
}

/** Whether `folder` is one of `roots` or inside one. */
export function isUnder(folder: string, roots: string[]): boolean {
  return roots.some((root) => folder === root || folder.startsWith(`${root}/`))
}

/**
 * The conflict to ask about: the one that has waited longest. A later one never
 * takes its place, so the open question cannot change under the pointer.
 */
export function nextConflict<T extends { status: string; askedAt?: number }>(items: T[]): T | undefined {
  let next: T | undefined
  for (const item of items) {
    if (item.status === 'conflict' && (!next || item.askedAt! < next.askedAt!)) next = item
  }
  return next
}

/**
 * What to do with an upload refused because the name is taken. `policy` is the
 * answer given for the whole batch, `sent` the mode that was refused. A folder
 * cannot be replaced.
 */
export function conflictAction(
  policy: Conflict | null,
  sent: Conflict,
  folderTaken = false,
): 'ask' | 'skip' | 'retry' | 'error' {
  if (sent !== 'fail') return 'error'
  if (policy === null || (policy === 'replace' && folderTaken)) return 'ask'
  return policy === 'fail' ? 'skip' : 'retry'
}

const ATTENTION = ['conflict', 'uploading', 'paused', 'error', 'queued', 'skipped', 'complete']

/** The rows worth rendering out of a list that may hold thousands. */
export function visibleUploads<T extends { status: string }>(items: T[], limit: number): T[] {
  if (items.length <= limit) return items
  return [...items]
    .sort((a, b) => ATTENTION.indexOf(a.status) - ATTENTION.indexOf(b.status))
    .slice(0, limit)
}
