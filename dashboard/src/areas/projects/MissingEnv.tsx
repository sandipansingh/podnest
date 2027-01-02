import { useMutation } from '@tanstack/react-query'
import { useState } from 'react'
import { api, client } from '../../api/client'
import type { Service } from '../../api/schema'
import { Button, Field, Problem } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { Check, focus } from '../../ui/fields'
import { AskBeforeLeaving } from '../../ui/unsaved'
import { Window } from '../../ui/Window'
import { useRefresh } from './data'

/** So many names say what it is about. The window has all of them. */
const SHOWN = 8

/** Env vars that the code names in its example file, and that nobody set. Often there are none. */
export function MissingEnv({ app, mayAdd }: { app: Service; mayAdd: boolean }) {
  const [adding, setAdding] = useState(false)
  const params = { path: { id: app.id } }
  const missing = api.useQuery('get', '/services/{id}/missing-env-vars', { params })
  const { file, names = [] } = missing.data ?? {}
  if (names.length === 0) return null
  const one = names.length === 1
  const more = names.length - SHOWN
  return (
    <div className="flex flex-wrap items-center justify-between gap-3 rounded-md border border-line px-3 py-2">
      <div className="min-w-0 flex-1 basis-60">
        <p>
          {one ? '1 name' : `${names.length} names`} in {file} {one ? 'is' : 'are'} not set here
        </p>
        <p className="text-muted wrap-anywhere">
          <span className="font-mono">{names.slice(0, SHOWN).join(', ')}</span>
          {more > 0 && ` and ${more} more`}. The app may work without {one ? 'it' : 'some of them'}.
        </p>
      </div>
      {mayAdd && (
        <Button look="plain" onClick={() => setAdding(true)}>
          {one ? 'Add it' : 'Add them'}
        </Button>
      )}
      <AskBeforeLeaving>
        {adding && <AddMissing app={app} names={names} close={() => setAdding(false)} />}
      </AskBeforeLeaving>
    </div>
  )
}

type Values = { name: string; value: string }[]

function AddMissing(props: { app: Service; names: string[]; close: () => void }) {
  const { app, close } = props
  // The list behind this window gets shorter while the values are saved.
  const [names, setNames] = useState(props.names)
  const [problem, setProblem] = useState<string>()
  const refresh = useRefresh()
  const add = useMutation({
    // `gcTime` forgets the values when this window is closed.
    gcTime: 0,
    mutationFn: async ({ vars, secret }: { vars: Values; secret: boolean }) => {
      const params = { path: { id: app.id } }
      let answer: unknown
      try {
        for (const one of vars) {
          const body = { ...one, secret, build_time: true, scope_type: 'service' as const }
          answer = (await client.POST('/services/{id}/env-vars', { params, body })).data
          // Trying again must not meet what worked.
          setNames((left) => left.filter((name) => name !== one.name))
        }
      } finally {
        await refresh()
      }
      return answer
    },
    onSuccess: (answer, { vars }) => {
      // Each one is a change of its own, so only a single one can be taken back here.
      if (vars.length === 1) offerUndo(`${vars[0]!.name} was added.`, answer)
      close()
    },
  })
  return (
    <Window title="Add the env vars that are not set" wide close={close}>
      <form
        className="flex flex-col gap-5"
        onSubmit={(event) => {
          event.preventDefault()
          const form = new FormData(event.currentTarget)
          const all = names.map((name) => ({ name, value: String(form.get(`env ${name}`) ?? '') }))
          const vars = all.filter(({ value }) => value !== '')
          setProblem(vars.length === 0 ? 'Fill in at least one value.' : undefined)
          if (vars.length > 0) add.mutate({ vars, secret: form.get('is_secret') === 'on' })
        }}
      >
        <p className="text-muted">
          Only this app gets them, from its next deploy on. What you leave empty is not added.
        </p>
        {names.map((name, at) => (
          <Field
            key={name}
            ref={at === 0 ? focus : undefined}
            label={name}
            name={`env ${name}`}
            autoComplete="off"
            autoCapitalize="none"
            spellCheck={false}
          />
        ))}
        <Check
          name="is_secret"
          label="Secret"
          defaultChecked
          hint="Nobody can see the values again, only replace them."
        />
        <Problem error={problem ? new Error(problem) : add.error} />
        <div className="flex justify-end gap-2">
          <Button look="quiet" onClick={close}>
            Cancel
          </Button>
          <Button type="submit" disabled={add.isPending}>
            Add
          </Button>
        </div>
      </form>
    </Window>
  )
}
