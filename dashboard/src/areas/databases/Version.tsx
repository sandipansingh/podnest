import { useState } from 'react'
import { api } from '../../api/client'
import type { DatabaseWayBack } from '../../api/schema'
import { Button, Field, Load } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm } from '../../ui/changes'
import { Select } from '../../ui/fields'
import { useStores } from '../backups/data'
import { StoreSelect } from '../backups/parts'
import { type Database, type Place, useChanged, useVersions } from './data'
import { imageFor, removeBefore } from './extras'
import { limitsOf, versionFrom } from './form'
import { Ask, Line, Waits } from './parts'

/** The update to a newer version, and the way back from it or from before it was emptied. */
export function Version({ database, place }: { database: Database; place: Place }) {
  const versions = useVersions(database)
  const [asks, setAsks] = useState<'update' | 'back'>()
  const [waits, setWaits] = useState(false)
  const close = () => setAsks(undefined)
  const done = (answer: object) => {
    setWaits(!('id' in answer))
    close()
  }
  const { engine_name: kind, state } = database.database
  return (
    <Section title="Version">
      <Load query={versions}>
        {({ version, newer, way_back: back }) => {
          if (state === 'updating') {
            return (
              <Line>
                <p>The update runs. You can leave this page.</p>
                <p className="text-muted">
                  Podnest first tries it with a copy of the data. Apps lose the database only at the
                  end, while its data is copied.
                </p>
              </Line>
            )
          }
          return (
            <>
              <Line
                action={
                  newer.length > 0 && (
                    <Button look="warn-soft" onClick={() => setAsks('update')}>
                      Update
                    </Button>
                  )
                }
              >
                <p>
                  {kind} {version}
                </p>
                <p className="text-muted">
                  {newer.length > 0
                    ? `You can update it to ${newer.join(' or ')}. Its data goes along.`
                    : 'Podnest offers no newer version of it.'}
                </p>
              </Line>
              {back && (
                <Line
                  action={
                    <Button look="warn-soft" onClick={() => setAsks('back')}>
                      Go back
                    </Button>
                  }
                >
                  <p>
                    {back.version === version
                      ? `Its data from ${when(back.since)} is still there.`
                      : `It had version ${back.version} until ${when(back.since)}.`}
                  </p>
                  <p className="text-muted">
                    You can go back to {back.version !== version && 'that version and '}the data
                    from then, until {when(back.until)}.
                  </p>
                </Line>
              )}
              {asks === 'update' && (
                <Update {...{ database, place, newer, done, close }} from={version} />
              )}
              {asks === 'back' && back && (
                <GoBack {...{ database, back, done, close }} same={back.version === version} />
              )}
            </>
          )
        }}
      </Load>
      {waits && <Waits />}
    </Section>
  )
}

const when = (at: number) =>
  new Date(at).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })

function Update(props: {
  database: Database
  place: Place
  from: string
  newer: string[]
  done: (answer: object) => void
  close: () => void
}) {
  const { database, place, from, newer, done, close } = props
  const { id, name, settings } = database
  const stores = useStores()
  const [chosen, setChosen] = useState<string>()
  const [to, setTo] = useState(newer[0] ?? '')
  const changed = useChanged()
  const update = api.useMutation('post', '/databases/{id}/version', {
    onSuccess: async (answer) => {
      // No "Undo" while it runs. The way back is on this page afterwards.
      await changed('', {})
      done(answer)
    },
  })
  const own = limitsOf(settings).image
  const remove = removeBefore(own, from, to)
  const ofTeam = stores.data?.filter((store) => store.team_id === place.project.team_id) ?? []
  const store = ofTeam.find((one) => one.id === chosen) ?? ofTeam[0]
  return (
    <Ask
      look="warn"
      title={`Update ${name}?`}
      action="Update"
      pending={update.isPending || !store}
      error={update.error}
      fields={['version', 'image', 'store_id']}
      submit={(form) => {
        if (store) update.mutate({ params: { path: { id } }, body: versionFrom(form, store.id) })
      }}
      close={close}
    >
      <p>
        Check first that your apps work with the new version. Podnest makes a backup and tries it
        with the new version while the database runs. Then apps lose the database until all its data
        is copied, which can take long for a large one.
      </p>
      <p>
        If anything fails, version {from} goes on with all its data. After the update, you can go
        back for 7 days.
      </p>
      <Select
        label="New version"
        name="version"
        value={to}
        onChange={(event) => setTo(event.target.value)}
        error={update.error}
      >
        {newer.map((version) => (
          <option key={version}>{version}</option>
        ))}
      </Select>
      {own && (
        <Field
          // Another version starts with its own image.
          key={to}
          label="Own image"
          name="image"
          defaultValue={imageFor(own, from, to)}
          hint={`Now ${own}. Fill in the one for the new version, or leave it empty for the official one.`}
          error={update.error}
        />
      )}
      {remove && (
        <p>
          PostGIS for version {to} comes without its address search. First run <code>{remove}</code>{' '}
          in the database, or the update fails.
        </p>
      )}
      {stores.data && (
        <>
          <p>The backup from before the update stays for 7 days.</p>
          <StoreSelect stores={ofTeam} value={store?.id} error={update.error} choose={setChosen} />
        </>
      )}
    </Ask>
  )
}

function GoBack(props: {
  database: Database
  back: DatabaseWayBack
  /** Only the data is another, such as after it was emptied. */
  same: boolean
  done: (answer: object) => void
  close: () => void
}) {
  const { database, back, same, done, close } = props
  const { id, name } = database
  const changed = useChanged()
  const go = api.useMutation('post', '/databases/{id}/go-back', {
    onSuccess: async (answer) => {
      await changed(
        `${name} goes back to ${same ? 'its data from before' : `version ${back.version}`}.`,
        answer,
      )
      done(answer)
    },
  })
  return (
    <Confirm
      look="warn"
      title={
        same ? `Bring back the data of ${name}?` : `Go back to version ${back.version} of ${name}?`
      }
      action="Go back"
      pending={go.isPending}
      error={go.error}
      onConfirm={() => go.mutate({ params: { path: { id } }, body: { volume_id: back.volume_id } })}
      close={close}
    >
      All its data goes back to {when(back.since)}. What was saved later is not in it, but you can
      come back to that for 7 days. Apps lose the database for a moment.
    </Confirm>
  )
}
