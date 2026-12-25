const GAP = 4
const MARGIN = 8

/**
 * Viewport coordinates for a popup menu: right-aligned under its trigger,
 * above it when there is no room below, and always kept on screen.
 */
export function menuPosition(
  trigger: { top: number; bottom: number; right: number },
  menu: { width: number; height: number },
  viewport: { width: number; height: number },
): { top: number; left: number } {
  const below = trigger.bottom + GAP
  const above = trigger.top - GAP - menu.height
  const fitsBelow = below + menu.height <= viewport.height - MARGIN
  const top = fitsBelow || above < MARGIN
    ? Math.max(MARGIN, Math.min(below, viewport.height - MARGIN - menu.height))
    : above
  const left = Math.max(
    MARGIN,
    Math.min(trigger.right - menu.width, viewport.width - MARGIN - menu.width),
  )
  return { top, left }
}
