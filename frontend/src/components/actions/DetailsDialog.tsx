import { useEffect, useState, type FormEvent } from 'react'
import { EditPencil, Trash } from 'iconoir-react'
import { api } from '../../api/client'
import type { ActionDialogProps } from '../../lib/fileActions'
import { formatDate } from '../../lib/format'
import { encodeFsPath } from '../../lib/paths'
import { TAG_COLORS, type Comment, type Tag } from '../../lib/tags'
import {
  field,
  iconButton,
  ledgerLabel,
  meta,
  primaryButton,
  secondaryButton,
  textButton,
} from '../../lib/ui'
import Loading from '../Loading'
import { reloadTags, useTags } from '../tags/store'
import { TagDot } from '../tags/TagDots'
import Modal from './Modal'

const message = (err: unknown, fallback: string) => (err instanceof Error ? err.message : fallback)

export default function DetailsDialog({ entries, onClose }: ActionDialogProps) {
  const { path, name } = entries[0]
  return (
    <Modal title={name} onDismiss={onClose}>
      <div className="min-h-0 overflow-y-auto flex flex-col gap-5">
        <Tags path={path} />
        <Comments path={path} />
      </div>
      <div className="flex justify-end">
        <button type="button" className={secondaryButton} onClick={onClose}>
          Close
        </button>
      </div>
    </Modal>
  )
}

function Tags({ path }: { path: string }) {
  const { tags, byPath, error: loadError } = useTags()
  const applied = new Set(byPath.get(path)?.map((tag) => tag.id))
  const [name, setName] = useState('')
  const [color, setColor] = useState<string>(TAG_COLORS[0])
  /** The tag being renamed or recolored; `name` and `color` then edit it. */
  const [editing, setEditing] = useState<number | null>(null)
  const [deleting, setDeleting] = useState<Tag | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')

  const onItem = (id: number) => `/api/tags/${id}/files/${encodeFsPath(path)}`

  const change = async (work: () => Promise<unknown>) => {
    setBusy(true)
    setError('')
    try {
      await work()
      return true
    } catch (err) {
      setError(message(err, 'Could not change the tags'))
      return false
    } finally {
      await reloadTags()
      setBusy(false)
    }
  }

  const reset = () => {
    setEditing(null)
    setName('')
    setColor(TAG_COLORS[0])
  }

  const save = async (e: FormEvent) => {
    e.preventDefault()
    const body = { name: name.trim(), color }
    if (!body.name) return
    const saved = await change(async () => {
      if (editing !== null) return api.patch(`/api/tags/${editing}`, body)
      const tag = await api.post<Tag>('/api/tags', body)
      await api.put(onItem(tag.id))
    })
    if (saved) reset()
  }

  return (
    <section aria-label="Tags" className="flex flex-col gap-2">
      <h3 className={ledgerLabel}>Tags</h3>
      {(error || loadError) && (
        <p role="alert" className="text-[14px] text-danger">{error || loadError}</p>
      )}
      <ul>
        {tags.map((tag) => (
          <li key={tag.id} className="flex items-center gap-2">
            <label className="flex flex-1 min-w-0 items-center gap-2.5 h-10 cursor-pointer">
              <input
                type="checkbox"
                checked={applied.has(tag.id)}
                disabled={busy}
                onChange={(e) => {
                  const on = e.target.checked
                  void change(() => (on ? api.put(onItem(tag.id)) : api.delete(onItem(tag.id))))
                }}
                className="size-4 accent-[var(--f-accent)]"
              />
              <TagDot tag={tag} />
              <span className="truncate text-[15px]">{tag.name}</span>
            </label>
            {tag.can_edit && (
              <>
                <button
                  type="button"
                  className={iconButton}
                  aria-label={`Edit tag ${tag.name}`}
                  title="Rename or recolor"
                  onClick={() => {
                    setEditing(tag.id)
                    setName(tag.name)
                    setColor(tag.color)
                  }}
                >
                  <EditPencil width={16} height={16} strokeWidth={1.8} />
                </button>
                <button
                  type="button"
                  className={`${iconButton} hover:!text-danger`}
                  aria-label={`Delete tag ${tag.name}`}
                  title="Delete tag"
                  onClick={() => setDeleting(tag)}
                >
                  <Trash width={16} height={16} strokeWidth={1.8} />
                </button>
              </>
            )}
          </li>
        ))}
      </ul>

      {deleting && (
        <div role="group" aria-label={`Confirm deleting ${deleting.name}`} className="flex flex-wrap items-center gap-2">
          <p className="flex-1 min-w-40 text-[14px] text-ink-2">
            Delete “{deleting.name}” from every file, for everyone?
          </p>
          <button type="button" className={textButton} autoFocus onClick={() => setDeleting(null)}>
            Cancel
          </button>
          <button
            type="button"
            className={`${primaryButton} !bg-danger`}
            disabled={busy}
            onClick={async () => {
              await change(() => api.delete(`/api/tags/${deleting.id}`))
              setDeleting(null)
            }}
          >
            Delete tag
          </button>
        </div>
      )}

      <form onSubmit={(e) => void save(e)} className="flex flex-col gap-2">
        <div className="flex gap-2">
          <input
            value={name}
            onChange={(e) => setName(e.target.value)}
            maxLength={50}
            className={`${field} !h-10 flex-1`}
            placeholder="New tag"
            aria-label={editing === null ? 'New tag name' : 'Tag name'}
          />
          <button type="submit" className={secondaryButton} disabled={busy || !name.trim()}>
            {editing === null ? 'Add' : 'Save'}
          </button>
          {editing !== null && (
            <button type="button" className={textButton} onClick={reset}>
              Cancel
            </button>
          )}
        </div>
        <div role="radiogroup" aria-label="Tag color" className="flex flex-wrap gap-2">
          {TAG_COLORS.map((value) => (
            <button
              key={value}
              type="button"
              role="radio"
              aria-checked={color === value}
              aria-label={value}
              onClick={() => setColor(value)}
              className={`size-7 rounded-full border-2 ${color === value ? 'border-ink' : 'border-transparent'}`}
              style={{ background: value }}
            />
          ))}
        </div>
      </form>
    </section>
  )
}

function Comments({ path }: { path: string }) {
  const url = `/api/comments/files/${encodeFsPath(path)}`
  const [comments, setComments] = useState<Comment[] | null>(null)
  const [attempt, setAttempt] = useState(0)
  const [draft, setDraft] = useState('')
  const [editing, setEditing] = useState<{ id: number; body: string } | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')

  useEffect(() => {
    const controller = new AbortController()
    api
      .get<{ comments: Comment[] }>(url, controller.signal)
      .then((res) => setComments(res.comments))
      .catch((err) => {
        if (!controller.signal.aborted) setError(message(err, 'Could not load comments'))
      })
    return () => controller.abort()
  }, [url, attempt])

  const change = async (work: () => Promise<unknown>) => {
    setBusy(true)
    setError('')
    try {
      await work()
      return true
    } catch (err) {
      setError(message(err, 'Could not save the comment'))
      return false
    } finally {
      setAttempt((n) => n + 1)
      setBusy(false)
    }
  }

  const add = async (e: FormEvent) => {
    e.preventDefault()
    if (!draft.trim()) return
    if (await change(() => api.post(url, { body: draft }))) setDraft('')
  }

  return (
    <section aria-label="Comments" className="flex flex-col gap-2">
      <h3 className={ledgerLabel}>Comments</h3>
      {error && <p role="alert" className="text-[14px] text-danger">{error}</p>}
      {comments === null ? (
        !error && <Loading label="Loading comments" fill={false} />
      ) : (
        <ul className="flex flex-col gap-3">
          {comments.map((comment) => (
            <li key={comment.id} className="border-b border-rule pb-2">
              <p className={meta}>
                {comment.username} · {formatDate(new Date(comment.created_at * 1000).toISOString())}
                {comment.updated_at !== null && ' · edited'}
              </p>
              {editing?.id === comment.id ? (
                <div className="flex flex-col gap-2 pt-1">
                  <textarea
                    value={editing.body}
                    onChange={(e) => setEditing({ id: comment.id, body: e.target.value })}
                    maxLength={4000}
                    rows={3}
                    autoFocus
                    aria-label="Edit comment"
                    className={`${field} !h-auto py-2`}
                  />
                  <div className="flex justify-end gap-2">
                    <button type="button" className={textButton} onClick={() => setEditing(null)}>
                      Cancel
                    </button>
                    <button
                      type="button"
                      className={secondaryButton}
                      disabled={busy || !editing.body.trim()}
                      onClick={async () => {
                        const { body } = editing
                        if (await change(() => api.patch(`/api/comments/${comment.id}`, { body }))) {
                          setEditing(null)
                        }
                      }}
                    >
                      Save
                    </button>
                  </div>
                </div>
              ) : (
                <div className="flex items-start gap-1">
                  <p className="flex-1 min-w-0 whitespace-pre-wrap break-words text-[15px]">
                    {comment.body}
                  </p>
                  {comment.can_edit && (
                    <button
                      type="button"
                      className={iconButton}
                      aria-label="Edit comment"
                      title="Edit"
                      onClick={() => setEditing({ id: comment.id, body: comment.body })}
                    >
                      <EditPencil width={16} height={16} strokeWidth={1.8} />
                    </button>
                  )}
                  {comment.can_delete && (
                    <button
                      type="button"
                      className={`${iconButton} hover:!text-danger`}
                      aria-label="Delete comment"
                      title="Delete"
                      disabled={busy}
                      onClick={() => void change(() => api.delete(`/api/comments/${comment.id}`))}
                    >
                      <Trash width={16} height={16} strokeWidth={1.8} />
                    </button>
                  )}
                </div>
              )}
            </li>
          ))}
        </ul>
      )}
      <form onSubmit={(e) => void add(e)} className="flex flex-col gap-2">
        <textarea
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          maxLength={4000}
          rows={2}
          placeholder="Add a comment"
          aria-label="New comment"
          className={`${field} !h-auto py-2`}
        />
        <div className="flex justify-end">
          <button type="submit" className={primaryButton} disabled={busy || !draft.trim()}>
            Comment
          </button>
        </div>
      </form>
    </section>
  )
}
