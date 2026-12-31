import { Link, useLocation } from '@tanstack/react-router'
import { ShieldAlert } from 'lucide-react'
import type { Me } from '../../api/schema'
import { buttonLook } from '../../ui'

/** On every page, because those of the team only say that they do not exist. */
export function CodesNeeded({ me }: { me: Me }) {
  const here = useLocation({ select: (location) => location.pathname === '/account' })
  const teams = closedTeams(me)
  if (teams.length === 0) return null
  const names =
    teams.length === 1
      ? `The team ${teams[0]} requires`
      : `The teams ${teams.slice(0, -1).join(', ')} and ${teams.at(-1)} require`
  return (
    <section
      aria-label="Two-factor codes needed"
      className="mb-6 flex flex-wrap items-center gap-x-4 gap-y-3 rounded-lg border border-line bg-panel p-4"
    >
      <ShieldAlert size={18} aria-hidden="true" className="shrink-0 text-building" />
      <div className="min-w-0 flex-1 basis-60">
        <p className="font-medium wrap-anywhere">{names} two-factor codes</p>
        <p className="text-muted">
          {here
            ? 'Switch them on below. Until then you and your API keys cannot reach the team.'
            : 'Until you set them up, you and your API keys cannot reach the team.'}
        </p>
      </div>
      {!here && (
        <Link to="/account" className={buttonLook('plain')}>
          Set up codes
        </Link>
      )}
    </section>
  )
}

/** The names of the teams that let the person in only with codes. A team can be there twice. */
export const closedTeams = (me: Me) => [
  ...new Set(me.teams.filter((team) => team.needs_two_factor).map((team) => team.name)),
]
