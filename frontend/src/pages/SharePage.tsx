// The page behind a share link. No sign-in, so it uses plain `fetch`: the app's
// client treats a 401 as an ended session.
import { useCallback, useEffect, useState, type FormEvent } from 'react'
import { useParams } from 'react-router'
import { Download, Folder, Page } from 'iconoir-react'
import Brand from '../components/Brand'
import Loading from '../components/Loading'
import { formatSize } from '../lib/format'
import {
  previewKind,
  publicShareUrl,
  type PublicItem,
  type PublicShare,
} from '../lib/shares'
import { field, iconButton, meta, primaryButton, secondaryButton, textButton } from '../lib/ui'

class ShareError extends Error {
  status: number

  constructor(status: number, message: string) {
    super(message)
    this.status = status
  }
}

async function readJson<T>(url: string, init?: RequestInit): Promise<T> {
  const res = await fetch(url, init)
  const body = await res.json().catch(() => ({ error: res.statusText }))
  if (!res.ok) throw new ShareError(res.status, body.error ?? res.statusText)
  return body as T
}

export default function SharePage() {
  const { token = '' } = useParams()
  const [grant, setGrant] = useState<string | null>(null)
  const [share, setShare] = useState<PublicShare | null>(null)
  const [error, setError] = useState<string | null>(null)

  useEffect(() => {
    let current = true
    readJson<PublicShare>(publicShareUrl(token, '', { grant }))
      .then((info) => current && setShare(info))
      .catch((err: Error) => current && setError(err.message))
    return () => {
      current = false
    }
  }, [token, grant])

  /** The grant lasts an hour; after that the password is asked again. */
  const relock = useCallback(() => setGrant(null), [])

  return (
    <div className="min-h-screen flex flex-col items-center px-4 py-8 gap-6">
      <Brand />
      <main className="w-full max-w-[640px] flex flex-col gap-4">
        {error ? (
          <p role="alert" className="text-center text-[15px] text-danger">
            {error}
          </p>
        ) : !share ? (
          <Loading fill={false} />
        ) : share.password_required ? (
          <Unlock token={token} onUnlocked={setGrant} />
        ) : (
          <Contents token={token} grant={grant} share={share} onLocked={relock} />
        )}
      </main>
    </div>
  )
}

function Unlock({ token, onUnlocked }: { token: string; onUnlocked: (grant: string) => void }) {
  const [password, setPassword] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)

  const submit = async (e: FormEvent) => {
    e.preventDefault()
    setBusy(true)
    setError(null)
    try {
      const { grant } = await readJson<{ grant: string }>(publicShareUrl(token, 'unlock'), {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ password }),
      })
      onUnlocked(grant)
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Could not open the link')
    }
    setBusy(false)
  }

  return (
    <form onSubmit={(e) => void submit(e)} className="flex flex-col gap-3">
      <p className="text-[15px]">This link is protected by a password.</p>
      <input
        type="password"
        autoFocus
        value={password}
        onChange={(e) => setPassword(e.target.value)}
        aria-label="Password"
        className={field}
      />
      {error && (
        <p role="alert" className="text-[14px] text-danger">
          {error}
        </p>
      )}
      <button type="submit" disabled={busy || !password} className={primaryButton}>
        {busy ? 'Opening…' : 'Open'}
      </button>
    </form>
  )
}

interface ContentsProps {
  token: string
  grant: string | null
  share: PublicShare
  onLocked: () => void
}

function Contents({ token, grant, share, onLocked }: ContentsProps) {
  const limited = share.downloads_left !== null
  return (
    <>
      <header className="flex flex-col gap-1">
        <h1 className="font-display font-semibold text-[30px] leading-tight break-words">{share.name}</h1>
        <p className={meta}>
          {share.is_dir ? 'Folder' : formatSize(share.size ?? 0)}
          {limited && ` · ${share.downloads_left} downloads left`}
          {share.expires_at !== null && ` · Expires ${new Date(share.expires_at * 1000).toLocaleString()}`}
        </p>
      </header>
      <a href={publicShareUrl(token, 'download', { grant })} download className={primaryButton}>
        <Download width={18} height={18} strokeWidth={1.8} />
        {share.is_dir ? 'Download all as ZIP' : 'Download'}
      </a>
      {share.is_dir ? (
        <FolderView token={token} grant={grant} previews={!limited} onLocked={onLocked} />
      ) : (
        !limited && <Preview token={token} grant={grant} name={share.name ?? ''} path="" />
      )}
    </>
  )
}

function Preview({ token, grant, name, path }: { token: string; grant: string | null; name: string; path: string }) {
  const kind = previewKind(name)
  if (!kind) return null
  const src = publicShareUrl(token, 'download', { grant, path, inline: true })
  if (kind === 'image') return <img src={src} alt={name} className="max-w-full self-center rounded-[10px]" />
  if (kind === 'video') return <video src={src} controls preload="metadata" className="w-full rounded-[10px]" />
  if (kind === 'audio') return <audio src={src} controls preload="metadata" className="w-full" />
  return (
    <a href={src} target="_blank" rel="noopener noreferrer" className={secondaryButton}>
      View
    </a>
  )
}

interface FolderViewProps {
  token: string
  grant: string | null
  previews: boolean
  onLocked: () => void
}

function FolderView({ token, grant, previews, onLocked }: FolderViewProps) {
  const [folder, setFolder] = useState('')
  const [open, setOpen] = useState<string | null>(null)
  const [listing, setListing] = useState<{ folder: string; items: PublicItem[] } | null>(null)
  const [error, setError] = useState<string | null>(null)

  useEffect(() => {
    let current = true
    readJson<{ items: PublicItem[] }>(publicShareUrl(token, 'files', { grant, path: folder }))
      .then((res) => {
        if (!current) return
        setListing({ folder, items: res.items })
        setError(null)
      })
      .catch((err: ShareError) => {
        if (!current) return
        if (err.status === 401) onLocked()
        else setError(err.message)
      })
    return () => {
      current = false
    }
  }, [token, grant, folder, onLocked])

  const go = (next: string) => {
    setFolder(next)
    setOpen(null)
  }
  const join = (name: string) => (folder ? `${folder}/${name}` : name)

  return (
    <div className="border-t border-rule">
      {folder && (
        <div className="flex items-center gap-2 py-2 border-b border-rule">
          <button
            type="button"
            onClick={() => go(folder.split('/').slice(0, -1).join('/'))}
            className={textButton}
          >
            Back
          </button>
          <span className={`${meta} min-w-0 break-words`}>{folder}</span>
        </div>
      )}
      {error && (
        <p role="alert" className="py-3 text-[14px] text-danger">
          {error}
        </p>
      )}
      {listing?.folder !== folder ? (
        !error && <Loading fill={false} />
      ) : listing.items.length === 0 ? (
        <p className="py-8 text-center text-[15px] text-ink-2">This folder is empty.</p>
      ) : (
        <ul>
          {listing.items.map((item) => {
            const path = join(item.name)
            const viewable = previews && !item.is_dir && previewKind(item.name) !== null
            const Icon = item.is_dir ? Folder : Page
            return (
              <li key={item.name} className="border-b border-rule py-2 flex flex-col gap-2">
                <div className="flex items-center gap-3">
                  <Icon width={20} height={20} strokeWidth={1.8} className="shrink-0" />
                  {item.is_dir || viewable ? (
                    <button
                      type="button"
                      onClick={() => (item.is_dir ? go(path) : setOpen(open === path ? null : path))}
                      className="min-w-0 flex-1 text-left text-[15px] font-medium break-words"
                    >
                      {item.name}
                    </button>
                  ) : (
                    <span className="min-w-0 flex-1 text-[15px] font-medium break-words">{item.name}</span>
                  )}
                  {!item.is_dir && <span className={meta}>{formatSize(item.size)}</span>}
                  <a
                    href={publicShareUrl(token, 'download', { grant, path })}
                    download
                    className={iconButton}
                    aria-label={`Download ${item.name}`}
                    title="Download"
                  >
                    <Download width={18} height={18} strokeWidth={1.8} />
                  </a>
                </div>
                {open === path && <Preview token={token} grant={grant} name={item.name} path={path} />}
              </li>
            )
          })}
        </ul>
      )}
    </div>
  )
}
