import { useEffect, useState } from 'react'

/** The time now, which moves on by itself. For texts such as `3 minutes ago`. */
export function useNow(every = 30_000) {
  const [now, setNow] = useState(Date.now)
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), every)
    return () => clearInterval(timer)
  }, [every])
  return now
}
