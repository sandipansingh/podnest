import type { ReactNode } from 'react'
import { Logo, useTitle } from './branding'

/** The frame of the screens before someone is signed in. */
export function SignedOutFrame({ title, children }: { title: string; children: ReactNode }) {
  useTitle(title)
  return (
    <main className="mx-auto flex min-h-dvh max-w-sm flex-col justify-center gap-6 p-6">
      <Logo className="h-8 self-start" />
      <h1 className="text-xl font-medium">{title}</h1>
      {children}
    </main>
  )
}
