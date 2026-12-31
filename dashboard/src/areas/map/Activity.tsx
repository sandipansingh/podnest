import { Link } from '@tanstack/react-router'
import { Activity as ActivityIcon, ChevronDown } from 'lucide-react'
import { useState } from 'react'
import type { Deploy } from '../../api/schema'
import { ago, isRunning, statusOf, summaryOf } from '../deploys/words'
import { useNow } from '../../ui/now'
import type { Item } from './facts'
import { StateIcon } from '../../ui/State'

const said = (deploy: Deploy) => {
  if (deploy.state === 'failed') return 'Deploy failed'
  if (deploy.state === 'canceled') return 'Deploy stopped'
  if (isRunning(deploy)) return 'Deploy started'
  return deploy.live ? 'Deploy went live' : 'Deploy finished'
}

/** The last deploys of the environment, over the right side of the map. */
export function Activity({ deploys, items }: { deploys: Deploy[]; items: Item[] }) {
  const [open, setOpen] = useState(true)
  const names = new Map(items.map(({ id, name }) => [id, name]))
  const mine = deploys.filter((deploy) => names.has(deploy.service_id)).slice(0, 12)
  const now = useNow()
  return (
    <section
      aria-label="Activity"
      className="flex max-h-full flex-col overflow-hidden rounded-lg border border-line-strong/70 bg-raised shadow-card"
    >
      <button
        type="button"
        aria-expanded={open}
        className="flex h-11 shrink-0 cursor-pointer items-center gap-2.5 px-4 font-semibold -outline-offset-2"
        onClick={() => setOpen(!open)}
      >
        <ActivityIcon size={16} className="text-muted" />
        Activity
        <ChevronDown
          size={16}
          className={`ml-auto text-muted transition-transform ${open ? '' : '-rotate-90'}`}
        />
      </button>
      {open && (
        <ul className="overflow-y-auto border-t border-line py-2 [scrollbar-width:thin]">
          {mine.length === 0 && <li className="px-4 py-2 text-muted">Nothing happened yet.</li>}
          {mine.map((deploy) => (
            <li key={deploy.id} className="relative flex gap-3 px-4 py-2.5 hover:bg-selected">
              <span className="pt-0.5">
                <StateIcon look={statusOf(deploy).look} />
              </span>
              <span className="min-w-0 leading-snug">
                <span className="block truncate font-semibold">{names.get(deploy.service_id)}</span>
                <Link
                  to="/deploys/$deployId"
                  params={{ deployId: deploy.id }}
                  title={summaryOf(deploy)}
                  className="block truncate -outline-offset-2 after:absolute after:inset-0"
                >
                  {said(deploy)}
                </Link>
                <span className="text-[13px] text-muted">{ago(deploy.created_at, now)}</span>
              </span>
            </li>
          ))}
        </ul>
      )}
    </section>
  )
}
