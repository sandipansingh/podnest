import type { ErrorComponentProps } from '@tanstack/react-router'
import { CloudOff, type LucideIcon, RotateCw, TriangleAlert } from 'lucide-react'
import type { ReactNode } from 'react'
import { Button, buttonLook, Screen } from '.'
import { Logo, useTitle } from './branding'
import { loadAgain, reasonOf } from './lost'

const LOST = 'This page did not load'
const BROKEN = 'This page stopped working'

/** In place of a page that failed. The menu around it still works. */
export function PageFailed({ error }: ErrorComponentProps) {
  const reason = reasonOf(error)
  if (reason === 'loads again') return <p className="text-muted">Loading…</p>
  return (
    <Screen title={reason === 'lost file' ? LOST : BROKEN}>
      <What error={error} />
    </Screen>
  )
}

/** In place of everything, for a page without the menu, or when the menu itself failed. */
export function AllFailed({ error }: ErrorComponentProps) {
  const reason = reasonOf(error)
  const title = reason === 'loads again' ? 'Loading…' : reason === 'lost file' ? LOST : BROKEN
  useTitle(title)
  return (
    <main className="mx-auto flex min-h-dvh w-full max-w-lg flex-col justify-center gap-6 p-4 py-10">
      <Logo className="h-7 self-start" />
      {reason === 'loads again' ? (
        <p className="text-muted">{title}</p>
      ) : (
        <What error={error} title={<h1 className="text-xl leading-7 font-semibold">{title}</h1>} />
      )}
    </main>
  )
}

function What({ error, title }: { error: unknown; title?: ReactNode }) {
  const isLost = reasonOf(error) === 'lost file'
  const Icon: LucideIcon = isLost ? CloudOff : TriangleAlert
  return (
    <div
      role="alert"
      className="flex max-w-lg flex-col items-start gap-5 rounded-lg border border-line bg-raised p-5 shadow-card"
    >
      <span className="grid size-10 place-items-center rounded-md border border-line-strong/60 bg-selected">
        <Icon size={18} />
      </span>
      <div className="flex w-full flex-col gap-2">
        {title}
        <p className="text-muted">
          {isLost
            ? 'A part of it got lost on the way, most often because the connection was gone for a moment. Nothing that you saved is gone.'
            : 'This is a mistake in Podnest, not yours. Loading the page again often helps.'}
        </p>
        {!isLost && error instanceof Error && error.message && (
          <p className="rounded-md border border-line bg-panel px-3 py-2 font-mono text-[13px] wrap-anywhere">
            {error.message}
          </p>
        )}
      </div>
      <div className="flex flex-wrap gap-2">
        <Button onClick={() => void loadAgain()}>
          <RotateCw size={16} />
          Try again
        </Button>
        {/* A full load, because what is in memory may be broken. */}
        <a href="/projects" className={buttonLook('plain')}>
          Go to your projects
        </a>
      </div>
    </div>
  )
}
