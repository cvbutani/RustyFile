/** Shared Foundry class strings. */

const button =
  'inline-flex items-center justify-center gap-2 h-10 px-4 rounded-[10px] text-[15px] font-semibold whitespace-nowrap transition disabled:opacity-40 disabled:pointer-events-none active:scale-[0.97]'

export const primaryButton = `${button} bg-accent text-on-accent hover:bg-accent-pressed`
export const secondaryButton = `${button} border border-rule-strong text-ink hover:bg-surface`
export const tonalButton = `${button} bg-accent-tint text-accent`
export const textButton = `${button} text-ink-2 hover:text-ink hover:bg-raised`
export const dangerButton = `${button} text-danger border border-rule-strong hover:bg-surface`

export const iconButton =
  'inline-flex items-center justify-center shrink-0 size-10 rounded-full text-ink-2 hover:text-ink hover:bg-raised transition disabled:opacity-40'

export const field =
  'h-12 w-full min-w-0 px-3.5 rounded-[10px] bg-surface border border-rule text-ink text-[15px] placeholder:text-ink-3 focus:outline-none focus:border-accent focus:ring-[3px] focus:ring-accent-tint transition'

/** Uppercase DM Mono label for ledger headings and states. */
export const ledgerLabel = 'font-mono text-[11px] font-medium uppercase tracking-[0.085em] text-ink-2'

/** DM Mono paths, sizes and timestamps. */
export const meta = 'font-mono text-[12px] text-ink-2 tabular-nums'

export const pageTitle = 'font-display font-semibold text-[39px] leading-none text-ink'

export const errorBanner =
  'border-b border-rule bg-surface px-4 py-2.5 flex items-center gap-3 text-[14px] text-danger'
