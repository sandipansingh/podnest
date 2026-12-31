import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Connection, FromStore } from '../../api/schema'
import { Field, Load } from '../../ui'
import { Check, Select } from '../../ui/fields'
import { pathHelp } from './env-store'

const FEW = { params: { query: { limit: 100 } } }

/** The secret stores of a team. Whoever may not see connections gets none, and no choice of them. */
export function useStores(team_id: string) {
  const may = useCan()('connections.read', { team_id })
  const connections = api.useQuery('get', '/connections', FEW, {
    enabled: may,
  })
  const stores = connections.data?.items.filter(
    (one) => one.kind === 'secrets' && one.team_id === team_id,
  )
  return { may, connections, stores: stores ?? [] }
}

/** Whether a value is typed here or read from a secret store. */
export function WhereFrom(props: { store: boolean; choose: (store: boolean) => void }) {
  return (
    <fieldset className="flex flex-col gap-2">
      <legend className="mb-2 font-medium">Where is the value?</legend>
      <Check
        type="radio"
        name="from"
        label="In Podnest"
        checked={!props.store}
        onChange={() => props.choose(false)}
      />
      <Check
        type="radio"
        name="from"
        label="In a secret store"
        hint="Such as Vault or Infisical. Podnest reads it at the start of each deploy, so a changed value needs a new deploy."
        checked={props.store}
        onChange={() => props.choose(true)}
      />
    </fieldset>
  )
}

type FieldsProps = {
  team_id: string
  saved?: FromStore | null | undefined
  error: unknown
}

/** Which store, and where in it. `storeOf` reads what was chosen. */
export function StoreFields({ team_id, saved, error }: FieldsProps) {
  const { connections, stores } = useStores(team_id)
  return (
    <Load query={connections}>
      {() =>
        stores.length === 0 ? (
          <NoStore team_id={team_id} />
        ) : (
          <Places stores={stores} saved={saved} error={error} />
        )
      }
    </Load>
  )
}

function NoStore({ team_id }: { team_id: string }) {
  const may = useCan()('connections.create', { team_id })
  return (
    <p className="text-muted">
      This team has no secret store yet.{' '}
      {may ? (
        <Link to="/connections" className="text-text underline underline-offset-4">
          Connect one
        </Link>
      ) : (
        'An Owner of the team can connect one.'
      )}
    </p>
  )
}

type PlacesProps = {
  stores: Connection[]
  saved?: FromStore | null | undefined
  error: unknown
}

function Places({ stores, saved, error }: PlacesProps) {
  const [chosen, setChosen] = useState(saved?.connection_id ?? stores[0]!.id)
  const providers = api.useQuery('get', '/providers')
  const store = stores.find(({ id }) => id === chosen)
  const provider = providers.data?.items.find(
    ({ kind, id }) => kind === 'secret_stores' && id === store?.provider,
  )
  return (
    <>
      <Select
        label="Secret store"
        name="connection_id"
        value={chosen}
        onChange={(event) => setChosen(event.target.value)}
        error={error}
      >
        {stores.map(({ id, name }) => (
          <option key={id} value={id}>
            {name}
          </option>
        ))}
      </Select>
      <Field
        label="Path"
        name="path"
        required
        autoComplete="off"
        autoCapitalize="none"
        spellCheck={false}
        defaultValue={saved?.path}
        hint={pathHelp(provider)}
        error={error}
      />
      <p className="text-muted">
        If the store does not answer, the deploy fails and the running version stays.
      </p>
      <p className="text-muted">
        An Admin of the team can read everything that the token of this store can read, by deploying
        an app that shows it. Use a token that reads only what your apps need.
      </p>
    </>
  )
}

/** What `StoreFields` holds, or nothing while there is no store to choose. */
export function storeOf(form: FormData): FromStore | undefined {
  const [connection_id, path] = [form.get('connection_id'), form.get('path')]
  if (typeof connection_id !== 'string' || typeof path !== 'string') return
  return { connection_id, path: path.trim() }
}
