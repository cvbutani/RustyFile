import { useEffect, useRef } from 'react'

/** False once a dialog has been closed under a request it started. */
export function useMounted() {
  const mounted = useRef(true)
  useEffect(() => {
    mounted.current = true
    return () => {
      mounted.current = false
    }
  }, [])
  return mounted
}
