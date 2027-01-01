import { Globe, Pencil, Power, Trash2, Waypoints } from 'lucide-react'
import type { ReactNode } from 'react'
import { Button } from '../../ui'
import { Status } from '../../ui/Status'
import { Tabs } from '../../ui/Tabs'
import { type Domain, stateOf } from './domain'

export const DomainTabs = () => (
  <Tabs
    label="Domains and tunnel"
    tabs={[
      { to: '/domains', title: 'All domains', icon: Globe },
      { to: '/domains/tunnel', title: 'Cloudflare Tunnel', icon: Waypoints },
    ]}
  />
)

type AddressProps = {
  /** Empty for a star, as nobody can open that. */
  href?: string
  name: string
  problem?: string
  /** Its state. On a phone it stands here, as a column of its own has no room. */
  children: ReactNode
}

/** An address, and below it what the server found wrong. */
export function Address({ href, name, problem, children }: AddressProps) {
  return (
    <>
      {href ? (
        <a href={href} target="_blank" rel="noreferrer" className="hover:underline">
          {name}
        </a>
      ) : (
        name
      )}
      {problem && <p className="max-w-prose font-normal text-failed">{problem}</p>}
      <div className="mt-2 font-normal md:hidden">{children}</div>
    </>
  )
}

/** The state, and while something is left to do, the way to it. */
export function State({ domain, open }: { domain: Domain; open: () => void }) {
  const { look, word, step } = stateOf(domain.status)
  const off = domain.is_off
  const done = step === 'done' || step === 'certificate'
  const link = done && !domain.proof_record ? 'Details' : 'What to do'
  return (
    <div className="flex flex-wrap items-center gap-x-3 gap-y-1 md:flex-nowrap">
      <Status look={off ? 'asleep' : look}>{off ? 'Switched off' : word}</Status>
      {(step !== 'done' || domain.proof_record || domain.dns_account) && (
        <button
          type="button"
          aria-label={`${link} for ${domain.host}`}
          className="cursor-pointer whitespace-nowrap underline decoration-line-strong underline-offset-4 hover:decoration-text"
          onClick={open}
        >
          {link}
        </button>
      )}
    </div>
  )
}

export const Certificate = ({ children }: { children: string }) => (
  <span className="whitespace-nowrap text-muted">{children}</span>
)

type RowButtonsProps = {
  host: string
  off: boolean
  change?: () => void
  power?: () => void
  remove?: () => void
}

export function RowButtons({ host, off, change, power, remove }: RowButtonsProps) {
  return (
    <>
      {change && (
        <Button look="plain" aria-label={`Change ${host}`} title="Change" onClick={change}>
          <Pencil size={16} className="my-0.5" />
        </Button>
      )}
      {power && (
        <Button
          look={off ? 'go-soft' : 'plain'}
          aria-label={`Switch ${host} ${off ? 'on' : 'off'}`}
          title={off ? 'Switch on' : 'Switch off'}
          onClick={power}
        >
          <Power size={16} className="my-0.5" />
        </Button>
      )}
      {remove && (
        <Button look="danger-soft" aria-label={`Remove ${host}`} title="Remove" onClick={remove}>
          <Trash2 size={16} className="my-0.5" />
        </Button>
      )}
    </>
  )
}
