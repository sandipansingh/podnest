import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import { Button, Field, Load, Panel } from '../../ui'
import { Section } from '../../ui/Card'
import { type Database, nameOf, type Place, targetOf, useChanged, useConnection } from './data'
import { ConnectedApps } from './ConnectedApps'
import { Folders } from './Folders'
import { ownComputer } from './words'
import { Ask, hasSecret, Line, OnlyOnce, Values, Waits } from './parts'

/** What an app needs to use the database. */
export function Connect({ database, place }: { database: Database; place: Place | undefined }) {
  const can = useCan()
  const connection = useConnection(database.id)
  if (database.database.is_file) return <Folders database={database} place={place} />
  return (
    <>
      {place && <ConnectedApps database={database} place={place} />}
      <Section
        title="Connect by hand"
        about={`Apps ${place ? `in ${nameOf(place)}` : 'in the same environment'} can use this address.`}
      >
        <Load query={connection}>
          {(found) => (
            <Panel>
              <Values
                of={[
                  ['Address', found.url_without_password],
                  ['Host', found.host],
                  ['Port', found.port],
                  ['Username', found.username],
                  ['Database name', found.database_name],
                ]}
              />
              <p className="mt-5 border-t border-line pt-4 text-muted">
                {found.url_without_password.includes('PASSWORD')
                  ? 'Put the password where the address says PASSWORD.'
                  : 'It also needs its token. A new password makes a new token, which you see once.'}
              </p>
            </Panel>
          )}
        </Load>
      </Section>
      {place && can('databases.update', targetOf(place)) && (
        <>
          <OwnComputer slug={database.slug} />
          <Password id={database.id} name={database.name} />
        </>
      )}
    </>
  )
}

/** The way in for a person, without opening the database to the internet. */
function OwnComputer({ slug }: { slug: string }) {
  const { signIn, open, run } = ownComputer(window.location, slug)
  return (
    <Section
      title="From your own computer"
      about="Through a private tunnel, with the podnest program. The database stays closed to the internet."
    >
      <Panel>
        <Values
          of={[
            ['Sign in, once', signIn],
            ['Open this database', open],
            ['Or run an app with it', run],
          ]}
        />
        <p className="mt-5 border-t border-line pt-4 text-muted">
          The second one shows the address for a program such as TablePlus or DBeaver, and keeps it
          open until you press Ctrl+C. Run the third one in the folder of an app that uses this
          database. It starts the app on your computer.
        </p>
      </Panel>
    </Section>
  )
}

function Password({ id, name }: { id: string; name: string }) {
  const [asks, setAsks] = useState(false)
  const changed = useChanged()
  // `gcTime` forgets the password when this page is closed.
  const change = api.useMutation('post', '/databases/{id}/password', {
    gcTime: 0,
    onSuccess: async (answer) => {
      await changed(`The password of ${name} was changed.`, answer)
      setAsks(false)
    },
  })
  const made = change.data
  return (
    <Section title="Password">
      {made && 'id' in made && hasSecret(made) ? (
        <OnlyOnce made={made}>
          <Button look="plain" onClick={change.reset}>
            I copied it
          </Button>
        </OnlyOnce>
      ) : (
        <Line
          action={
            <Button
              look="warn-soft"
              onClick={() => {
                change.reset()
                setAsks(true)
              }}
            >
              Change password
            </Button>
          }
        >
          <p>The password is saved, and Podnest never shows it again.</p>
          <p className="text-muted">If you lost it, make a new one.</p>
        </Line>
      )}
      {made && !('id' in made) && <Waits />}
      {asks && (
        <Ask
          look="warn"
          title={`Change the password of ${name}?`}
          action="Change password"
          pending={change.isPending}
          error={change.error}
          fields={['password']}
          submit={(form) => {
            const password = String(form.get('password') ?? '')
            change.mutate({ params: { path: { id } }, body: password ? { password } : {} })
          }}
          close={() => setAsks(false)}
        >
          <p>
            The database restarts, and nothing with the old password gets in any more. Connected
            apps get the new one when you deploy or restart them. Everywhere else, enter it
            yourself.
          </p>
          <Field
            label="New password"
            name="password"
            type="password"
            autoComplete="new-password"
            hint="Empty makes a strong one, which you see once."
            error={change.error}
          />
        </Ask>
      )}
    </Section>
  )
}
