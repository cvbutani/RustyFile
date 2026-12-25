/**
 * Copies the text of a field. `navigator.clipboard` exists only over HTTPS or
 * on localhost, so a server on the local network needs the older way.
 */
export async function copyFromField(field: HTMLInputElement): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(field.value)
    return true
  } catch {
    field.focus()
    field.select()
    return document.execCommand('copy')
  }
}
