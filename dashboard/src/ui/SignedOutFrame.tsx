import type { ReactNode } from 'react'
import { Logo, useTitle } from './branding'
import { Squares } from './Squares'

/** The frame of the screens before someone is signed in. */
export function SignedOutFrame({ title, children }: { title: string; children: ReactNode }) {
  useTitle(title)
  return (
    <div className="relative isolate flex min-h-dvh flex-col items-center justify-center px-4 py-12">
      <Squares />
      <main className="flex w-full max-w-[364px] flex-col gap-8">
        <div className="flex flex-col items-center gap-5 text-center">
          <Logo className="h-8" />
          <h1 className="text-[32px] leading-tight font-medium tracking-tight">{title}</h1>
        </div>
        {children}
      </main>
    </div>
  )
}
