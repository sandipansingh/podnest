import { type ReactNode, useEffect } from 'react'
import logo from '../../design/logo/logo-white.svg'

/** The frame of the screens before someone is signed in. */
export function SignedOutFrame({ title, children }: { title: string; children: ReactNode }) {
  useEffect(() => {
    document.title = `${title} · Podnest`
  }, [title])
  return (
    <main className="mx-auto flex min-h-dvh max-w-sm flex-col justify-center gap-6 p-6">
      <img src={logo} alt="Podnest" className="h-8 self-start" />
      <h1 className="text-xl font-medium">{title}</h1>
      {children}
    </main>
  )
}
