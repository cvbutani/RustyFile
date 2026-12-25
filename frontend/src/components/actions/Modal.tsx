import { useId, useLayoutEffect, useRef, type ReactNode } from 'react'

interface ModalProps {
  title: string
  /** Escape or a click on the backdrop. */
  onDismiss: () => void
  children: ReactNode
}

/**
 * Modal built on <dialog>, which keeps focus inside and the page behind inert.
 * The element marked `data-autofocus` is focused on opening.
 */
export default function Modal({ title, onDismiss, children }: ModalProps) {
  const ref = useRef<HTMLDialogElement>(null)
  const titleId = useId()
  // A text drag that ends on the backdrop also clicks it, and must not dismiss.
  const pressedBackdrop = useRef(false)

  useLayoutEffect(() => {
    const dialog = ref.current
    if (!dialog) return
    dialog.showModal()
    dialog.querySelector<HTMLElement>('[data-autofocus]')?.focus()
    // Closing before removal hands focus back to the opener.
    return () => dialog.close()
  }, [])

  return (
    <dialog
      ref={ref}
      aria-labelledby={titleId}
      onKeyDown={(e) => {
        if (e.key !== 'Escape') return
        e.preventDefault()
        onDismiss()
      }}
      onCancel={(e) => {
        e.preventDefault()
        onDismiss()
      }}
      // The browser may close it despite `preventDefault`; React decides when it goes.
      onClose={() => {
        const dialog = ref.current
        if (dialog?.isConnected && !dialog.open) dialog.showModal()
      }}
      onPointerDown={(e) => {
        pressedBackdrop.current = e.target === e.currentTarget
      }}
      onClick={(e) => {
        if (pressedBackdrop.current && e.target === e.currentTarget) onDismiss()
      }}
      className="m-auto w-[calc(100vw-2rem)] max-w-md max-h-[calc(100dvh-2rem)] p-0 rounded-[14px] border border-rule-strong bg-surface text-ink shadow-lg backdrop:bg-black/50"
    >
      <div className="flex flex-col gap-3 p-4 max-h-[calc(100dvh-2rem-2px)]">
        <h2 id={titleId} className="font-display font-semibold text-[22px] leading-tight break-words">
          {title}
        </h2>
        {children}
      </div>
    </dialog>
  )
}
