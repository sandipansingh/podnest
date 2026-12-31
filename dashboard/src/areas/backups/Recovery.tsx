import { useState } from 'react'
import { useCan } from '../../api/access'
import type { BackupRecoveryState } from '../../api/schema'
import { Button } from '../../ui'
import { type Look, Status } from '../../ui/Status'
import { List, Row } from '../../ui/Table'
import { Steps, Window } from '../../ui/Window'
import { Copy, Named, day } from '../teams/parts'
import { podnestOf, useRecovery, useSources, useStores } from './data'
import { SourceTile } from './parts'
import { PlanForm } from './PlanForm'
import { useTeams } from './teams'

const states: Record<BackupRecoveryState, { word: string; look: Look; about: string }> = {
  no_backup: {
    word: 'Not safe yet',
    look: 'failed',
    about: 'Podnest itself has no backup outside this server, so it could not come back.',
  },
  no_file: {
    word: 'One step left',
    look: 'building',
    about:
      'Podnest itself is backed up. Its recovery file is missing, and nobody can open the backups without it.',
  },
  old_file: {
    word: 'One step left',
    look: 'building',
    about:
      'The place for the backups has changed, so the recovery file does not fit any more. Make a new one.',
  },
  ready: { word: 'Ready', look: 'live', about: 'Everything can come back on a new server.' },
}

/** Whether Podnest could come back on a new server. Only the first team sees it. */
export function Recovery() {
  const recovery = useRecovery().data
  const stores = useStores().data
  const sources = useSources().data
  const podnest = podnestOf(useTeams())
  const can = useCan()
  const [open, setOpen] = useState<'plan' | 'steps'>()
  if (!recovery) return null
  const { state, file_made_at } = recovery
  const { word, look, about } = states[state]
  const close = () => setOpen(undefined)
  return (
    <>
      <List label="If this server is lost">
        <Row
          title={
            <Named
              icon={<SourceTile podnest />}
              about={
                file_made_at ? `${about} The recovery file is from ${day(file_made_at)}.` : about
              }
            >
              <span className="flex flex-wrap items-center gap-x-3 gap-y-1">
                If this server is lost
                <Status look={look}>{word}</Status>
              </span>
            </Named>
          }
        >
          {state !== 'no_backup' ? (
            <Button look="plain" onClick={() => setOpen('steps')}>
              {state === 'ready' ? 'How to restore' : 'Make the recovery file'}
            </Button>
          ) : (
            can('backups.create', podnest) && (
              <Button look="plain" onClick={() => setOpen('plan')}>
                Back up Podnest
              </Button>
            )
          )}
        </Row>
      </List>
      {open === 'plan' && stores && sources && (
        <PlanForm only={podnest} stores={stores} sources={sources} close={close} />
      )}
      {open === 'steps' && <HowTo close={close} />}
    </>
  )
}

const FILE = 'recovery-file.txt'

function HowTo({ close }: { close: () => void }) {
  return (
    <Window title="If this server is lost" wide close={close}>
      <Steps
        steps={[
          {
            title: 'Now: make the recovery file',
            children: (
              <Copy
                label="Run this on the server, as root"
                text={`podnest-admin recovery-file ${FILE}`}
              />
            ),
          },
          {
            title: 'Move it off this server, such as into a password manager',
            children: (
              <p className="text-muted">
                Treat it like a password: who has it can open every backup of this server. Then
                delete it here.
              </p>
            ),
          },
          {
            title: 'Later, on a new server with a new Podnest',
            children: (
              <div className="flex flex-col gap-2">
                <p className="text-muted">
                  Do not create an account on it first. A Podnest that is in use is never replaced.
                </p>
                <Copy
                  label="Run this there, with your file"
                  text={`podnest-admin restore-server ${FILE}`}
                />
              </div>
            ),
          },
        ]}
      />
      <Button look="plain" className="self-end" onClick={close}>
        Close
      </Button>
    </Window>
  )
}
