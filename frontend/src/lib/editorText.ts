/**
 * The text to edit, or null when the server sent none (not a text type, or
 * unreadable). Saving an editor opened on that would overwrite the file.
 */
export function editableText(info: { content?: string }): string | null {
  return info.content ?? null
}
