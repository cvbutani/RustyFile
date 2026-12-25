/**
 * The text to edit, or null when the server sent none (not a text type, or
 * unreadable). Saving an editor opened on that would overwrite the file.
 */
export function editableText(info: { content?: string }): string | null {
  return info.content ?? null
}

/**
 * Saves for the editor's open document. `open` starts a new document: a save
 * still running for the previous one neither reports back nor blocks the next.
 */
export function createSaver(onSaving: (saving: boolean) => void) {
  let document = 0
  let busy = false
  const setBusy = (value: boolean) => {
    busy = value
    onSaving(value)
  }
  return {
    open() {
      document++
      if (busy) setBusy(false)
    },
    async save<T>(write: () => Promise<T>, saved: (result: T) => void, failed: (error: unknown) => void) {
      if (busy) return
      const mine = document
      setBusy(true)
      try {
        const result = await write()
        if (mine === document) saved(result)
      } catch (error) {
        if (mine === document) failed(error)
      } finally {
        if (mine === document) setBusy(false)
      }
    },
  }
}
