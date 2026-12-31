import type { ReactNode } from 'react'
import { Logo, useTitle } from './branding'
import { field } from './scenes/field'
import { layers } from './scenes/layers'
import { Scene } from './scenes/Scene'

type Props = { title: string; children: ReactNode }

// TODO: only until one is chosen.
const side = () => new URLSearchParams(window.location.search).get('look') === 'side'

/** The frame of the screens before someone is signed in. */
export function SignedOutFrame({ title, children }: Props) {
  useTitle(title)
  const Frame = side() ? Beside : Behind
  return <Frame title={title}>{children}</Frame>
}

function Behind({ title, children }: Props) {
  return (
    <div className="relative isolate flex min-h-dvh flex-col items-center justify-center gap-8 px-4 py-12">
      <Scene draw={field} className="fixed inset-0 -z-10 size-full" />
      <Logo className="h-9" />
      <main className="flex w-full max-w-[400px] flex-col gap-6 rounded-xl border border-line-strong/70 bg-panel/90 p-8 shadow-[0_24px_80px_-12px_rgb(0_0_0),inset_0_1px_0_rgb(255_255_255/0.06)] backdrop-blur-md max-sm:p-6">
        <h1 className="text-lg font-semibold">{title}</h1>
        {children}
      </main>
    </div>
  )
}

function Beside({ title, children }: Props) {
  return (
    <div className="grid min-h-dvh lg:grid-cols-[minmax(30rem,5fr)_7fr]">
      <div className="flex flex-col p-8 max-sm:p-6">
        <Logo className="h-7 self-start" />
        <main className="m-auto flex w-full max-w-[352px] flex-col gap-8 py-12">
          <h1 className="text-[28px] leading-tight font-semibold tracking-tight">{title}</h1>
          {children}
        </main>
      </div>
      <div className="relative m-3 ml-0 overflow-hidden rounded-xl border border-line bg-[linear-gradient(160deg,#141416,#070708_55%,#000)] max-lg:hidden">
        <Scene draw={layers} className="absolute inset-0 size-full" />
      </div>
    </div>
  )
}
