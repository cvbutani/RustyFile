/** Applies the outcome of a request only if no newer one has started. */
export function latestOnly() {
  let count = 0
  return <T>(request: Promise<T>, done: (value: T) => void, failed: (err: unknown) => void) => {
    const mine = ++count
    return request.then(
      (value) => {
        if (mine === count) done(value)
      },
      (err: unknown) => {
        if (mine === count) failed(err)
      },
    )
  }
}
