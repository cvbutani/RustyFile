/** Types and pure helpers for the per-file action registry. */
import type { ComponentType, SVGProps } from 'react'
import type { FileEntry } from './types'

/** What the view hosting an action lets it do. */
export interface ActionContext {
  /** Silently re-fetch what the view shows (listing, and search results if shown). */
  refresh: () => Promise<void>
  reportError: (message: string) => void
  reportNotice: (message: string) => void
  clearSelection: () => void
}

export interface ActionDialogProps {
  entries: FileEntry[]
  ctx: ActionContext
  onClose: () => void
}

export interface FileAction {
  /** Unique across the registry. */
  id: string
  label: string | ((entries: FileEntry[]) => string)
  icon: ComponentType<SVGProps<SVGSVGElement>>
  /** Also offered in the selection bar, where `entries` may hold several items. */
  bulk?: boolean
  danger?: boolean
  appliesTo?: (entries: FileEntry[]) => boolean
  /** Called each time a row menu that lists this action opens. */
  onMenuOpen?: () => void
  /** A thrown or rejected error is shown through `ctx.reportError`. */
  run?: (entries: FileEntry[], ctx: ActionContext) => void | Promise<void>
  /** Rendered when the action is picked, instead of calling `run`. */
  Dialog?: ComponentType<ActionDialogProps>
}

export function applicableActions(
  actions: FileAction[],
  entries: FileEntry[],
  bulkOnly = false,
): FileAction[] {
  if (entries.length === 0) return []
  return actions.filter(
    (a) => (!bulkOnly || a.bulk === true) && (a.appliesTo?.(entries) ?? true),
  )
}

export function actionLabel(action: FileAction, entries: FileEntry[]): string {
  return typeof action.label === 'function' ? action.label(entries) : action.label
}

/**
 * The entries behind a selection, or null when some selected path is not in
 * `items`, so that no action ever runs on only part of a selection.
 */
export function resolveSelection(selected: Set<string>, items: FileEntry[]): FileEntry[] | null {
  const entries = items.filter((e) => selected.has(e.path))
  return entries.length === selected.size ? entries : null
}
