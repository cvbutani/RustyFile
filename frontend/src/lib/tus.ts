/**
 * Metadata for a TUS upload into `currentPath` (empty string = files root).
 *
 * The server treats `destination` as the containing directory and appends
 * `filename` itself, so never include the filename in `destination`.
 */
export function buildTusMetadata(
  currentPath: string,
  filename: string,
): Record<string, string> {
  const metadata: Record<string, string> = { filename }
  if (currentPath) {
    metadata.destination = currentPath
  }
  return metadata
}
