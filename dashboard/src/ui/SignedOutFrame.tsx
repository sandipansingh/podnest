import type { ReactNode } from 'react'
import { Logo, useTitle } from './branding'
import { Docks } from './Docks'

/** The frame of the screens before someone is signed in: one quiet column, and Docks beside it. */
export function SignedOutFrame({ title, children }: { title: string; children: ReactNode }) {
  useTitle(title)
  return (
    <div className="grid min-h-dvh lg:grid-cols-2">
      <main className="mx-auto flex w-full max-w-sm flex-col justify-center gap-6 p-6">
        <Logo className="h-8 self-start" />
        <h1 className="text-xl font-medium">{title}</h1>
        {children}
      </main>
      <Docks />
    </div>
  )
}
