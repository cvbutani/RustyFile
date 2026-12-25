import { Suspense, useCallback, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import type { FileEntry } from '../../lib/types'
import type { ActionContext, FileAction } from '../../lib/fileActions'
import { FileActionsContext } from './context'
import { useFileActionRegistry } from './registry'

interface Props {
  ctx: ActionContext
  /** An open dialog is closed when this changes (e.g. on folder navigation). */
  viewKey?: string
  children: ReactNode
}

interface OpenDialog {
  action: FileAction
  entries: FileEntry[]
  viewKey: string
  opener: Element | null
}

export default function FileActionsProvider({ ctx, viewKey = '', children }: Props) {
  const actions = useFileActionRegistry()
  const [dialog, setDialog] = useState<OpenDialog | null>(null)

  // Read through a ref so that rows do not re-render each time `ctx` changes.
  const latest = useRef({ ctx, viewKey })
  useLayoutEffect(() => {
    latest.current = { ctx, viewKey }
  }, [ctx, viewKey])

  const invoke = useCallback((action: FileAction, entries: FileEntry[]) => {
    if (action.Dialog) {
      setDialog({ action, entries, viewKey: latest.current.viewKey, opener: document.activeElement })
      return
    }
    void (async () => {
      try {
        await action.run?.(entries, latest.current.ctx)
      } catch (err) {
        latest.current.ctx.reportError(err instanceof Error ? err.message : 'Action failed')
      }
    })()
  }, [])

  const value = useMemo(() => ({ actions, invoke }), [actions, invoke])

  if (dialog && dialog.viewKey !== viewKey) setDialog(null)

  const close = () => {
    const opener = dialog?.opener
    setDialog(null)
    if (opener instanceof HTMLElement && opener.isConnected) opener.focus()
  }

  const Dialog = dialog?.action.Dialog

  return (
    <FileActionsContext.Provider value={value}>
      {children}
      {dialog && Dialog && (
        <Suspense fallback={null}>
          <Dialog entries={dialog.entries} ctx={ctx} onClose={close} />
        </Suspense>
      )}
    </FileActionsContext.Provider>
  )
}
