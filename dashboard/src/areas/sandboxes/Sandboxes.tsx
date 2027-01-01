import { Link } from '@tanstack/react-router'
import { FlaskConical, Plus, Settings2 } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import type { Sandbox } from '../../api/schema'
import { Button, Load, Panel, Screen } from '../../ui'
import { useNow } from '../../ui/now'
import { Status } from '../../ui/Status'
import { type Column, Table } from '../../ui/Table'
import { useTeams } from '../connections/data'
import { when } from '../teams/when'
import { useSandboxes, useSandboxSettings } from './data'
import { NewSandbox } from './NewSandbox'
import { SettingsForm } from './SettingsForm'
import { Stop } from './Stop'
import { isolationOf, stateOf } from './words'

const columns: Column<Sandbox>[] = [
  {
    title: 'Image',
    cell: ({ id, image, created_at }) => (
      <>
        <Link
          to="/sandboxes/$sandboxId"
          params={{ sandboxId: id }}
          className="font-mono text-[13px] font-medium wrap-anywhere hover:underline"
        >
          {image}
        </Link>
        <span className="block font-normal text-muted">
          Started <Time at={created_at} />
        </span>
      </>
    ),
  },
  {
    title: 'Status',
    cell: (sandbox) => {
      const { look, word } = stateOf(sandbox)
      return <Status look={look}>{word}</Status>
    },
  },
  { title: 'Ends', wideOnly: true, cell: (sandbox) => <Ends {...sandbox} /> },
  {
    title: 'Internet',
    wideOnly: true,
    cell: ({ internet }) => (internet ? 'Yes' : <span className="text-muted">No</span>),
  },
  { title: 'Separation', wideOnly: true, cell: isolationOf },
]

export function Ends({ ends_at, ended_at }: Pick<Sandbox, 'ends_at' | 'ended_at'>) {
  const at = ended_at ?? ends_at
  return at ? <Time at={at} /> : <span className="text-muted">–</span>
}

export function Time({ at }: { at: number }) {
  const now = useNow()
  return (
    <time dateTime={new Date(at).toISOString()} title={new Date(at).toLocaleString()}>
      {when(at, now)}
    </time>
  )
}

/** Short-lived containers for code that nobody checked. */
export default function Sandboxes() {
  const [open, setOpen] = useState<'new' | 'settings' | Sandbox>()
  const can = useCan()
  const sandboxes = useSandboxes()
  const settings = useSandboxSettings()
  const teams = useTeams().filter(({ id }) => can('sandboxes.create', { team_id: id }))
  const close = () => setOpen(undefined)
  // Who may not read the settings is told by the server when it refuses.
  const off = settings.data?.enabled === false
  const mayChange = settings.data && can('settings.update')
  return (
    <Screen
      title="Sandboxes"
      about="Short-lived containers for code that nobody checked, such as from an AI. Each one ends by itself."
      actions={
        <>
          {mayChange && !off && (
            <Button look="plain" onClick={() => setOpen('settings')}>
              <Settings2 size={16} />
              Settings
            </Button>
          )}
          {teams.length > 0 && !off && (
            <Button onClick={() => setOpen('new')}>
              <Plus size={16} />
              New sandbox
            </Button>
          )}
        </>
      }
    >
      {off && (
        <Panel>
          <div className="flex flex-wrap items-center justify-between gap-4">
            <div className="flex max-w-prose gap-4">
              <FlaskConical size={20} className="mt-0.5 shrink-0 text-muted" />
              <div>
                <p className="font-medium">Sandboxes are off</p>
                <p className="text-muted">
                  While they are off, nobody can start one, and they use nothing.
                </p>
              </div>
            </div>
            {mayChange && <Button onClick={() => setOpen('settings')}>Set up</Button>}
          </div>
        </Panel>
      )}
      <Load query={sandboxes}>
        {(all) =>
          off && all.length === 0 ? null : (
            <Table
              label="Sandboxes"
              rows={all}
              id={({ id }) => id}
              columns={columns}
              empty="No sandbox runs. One that ended stays here for a day."
              actions={(sandbox) =>
                sandbox.state !== 'ended' &&
                sandbox.state !== 'ending' &&
                can('sandboxes.stop', sandbox) && (
                  <Button
                    look="warn-soft"
                    aria-label={`Stop ${sandbox.image}`}
                    onClick={() => setOpen(sandbox)}
                  >
                    Stop
                  </Button>
                )
              }
            />
          )
        }
      </Load>
      {open === 'new' && <NewSandbox teams={teams} images={settings.data?.images} close={close} />}
      {open === 'settings' && settings.data && <SettingsForm saved={settings.data} close={close} />}
      {typeof open === 'object' && <Stop sandbox={open} close={close} />}
    </Screen>
  )
}
