import { useState } from 'react'
import { api } from '../../api/client'
import type { Service, VisitorSkips } from '../../api/schema'
import { Panel, Problem, Submit } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { TextArea } from '../../ui/fields'
import { useRefresh } from '../projects/data'

const lines = (form: FormData, name: string) =>
  String(form.get(name) ?? '')
    .split('\n')
    .map((line) => line.trim())
    .filter(Boolean)

/** Paths and addresses that are no visitors, such as the team itself. */
export function LeftOut({ app, skips }: { app: Service; skips: VisitorSkips }) {
  const [saved, setSaved] = useState(false)
  const refresh = useRefresh()
  const change = api.useMutation('put', '/services/{id}/visitor-skips', {
    onSuccess: async (answer) => {
      offerUndo('What is left out was changed.', answer)
      setSaved(true)
      setTimeout(() => setSaved(false), 1500)
      await refresh()
    },
  })
  return (
    <details>
      <summary className="cursor-pointer">Leave out of the visitor numbers</summary>
      <div className="mt-3">
        <Panel>
          {/* After an undo, the fields show what counts again. */}
          <form
            key={JSON.stringify(skips)}
            className="flex max-w-lg flex-col gap-4"
            onSubmit={(event) => {
              event.preventDefault()
              const form = new FormData(event.currentTarget)
              const body = { paths: lines(form, 'paths'), addresses: lines(form, 'addresses') }
              change.mutate({ params: { path: { id: app.id } }, body })
            }}
          >
            <p className="text-muted">
              These still count as requests, but not as page views or visitors. It counts from now
              on.
            </p>
            <TextArea
              label="Paths"
              name="paths"
              rows={3}
              placeholder="/admin/*"
              hint="One on each line. A star at the end means everything that begins like this."
              defaultValue={skips.paths.join('\n')}
              error={change.error}
            />
            <TextArea
              label="IP addresses"
              name="addresses"
              rows={3}
              placeholder="203.0.113.7"
              hint="One on each line, such as your own. Visitor addresses are cut short, so everyone in the same small network is left out too."
              defaultValue={skips.addresses.join('\n')}
              error={change.error}
            />
            <Problem error={change.error} fields={['paths', 'addresses']} />
            <div>
              <Submit pending={change.isPending} done={saved}>
                Save
              </Submit>
            </div>
          </form>
        </Panel>
      </div>
    </details>
  )
}
