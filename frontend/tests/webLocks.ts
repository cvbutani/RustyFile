// Node has Web Locks only from version 24, and CI runs 22. Without them
// session.ts uses its localStorage lease, whose real timers hang tests written
// for Web Locks. tabs.test.ts covers the lease.
let tail: Promise<unknown> = Promise.resolve()

Object.defineProperty(globalThis.navigator, 'locks', {
  configurable: true,
  value: {
    request: (_name: string, task: () => Promise<unknown>) => {
      const run = tail.then(task)
      tail = run.catch(() => {})
      return run
    },
  },
})
