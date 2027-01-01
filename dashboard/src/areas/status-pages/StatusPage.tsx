import { Link, useNavigate, useParams } from '@tanstack/react-router'
import { ExternalLink } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { StatusPage as Page } from '../../api/schema'
import { Button, buttonLook, Field, Load, Panel, Problem, Screen, Submit } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm, offerUndo } from '../../ui/changes'
import { Copy } from '../../ui/Copy'
import { TextArea } from '../../ui/fields'
import { Trail } from '../../ui/Trail'
import { useRefresh } from '../projects/data'
import { Apps } from './Apps'
import { Notes } from './Notes'
import { addressOf, badgeOf, EDIT, OnOff } from './parts'

export default function StatusPage() {
  const { pageId = '' } = useParams({ strict: false })
  const page = api.useQuery('get', '/status-pages/{id}', { params: { path: { id: pageId } } })
  return (
    <>
      <Trail steps={[{ to: '/status-pages', title: 'Status pages' }]} />
      <Load query={page}>{(found) => <Opened key={found.id} page={found} />}</Load>
    </>
  )
}

function Opened({ page }: { page: Page }) {
  const can = useCan()
  const mayChange = can(EDIT, { team_id: page.team_id })
  return (
    <Screen
      title={page.name}
      status={<OnOff page={page} />}
      about={
        page.on
          ? 'Everyone who has the address can see this page.'
          : 'Nobody can see this page yet. Its address answers as if there was none.'
      }
      actions={mayChange && <Switch page={page} />}
    >
      {!page.monitoring && (
        <p className="rounded-lg border border-building/30 bg-building-bg/40 px-5 py-4">
          Podnest does not check your apps right now, so the page says “Not measured”.{' '}
          {can('settings.update') ? (
            <Link to="/servers/alerts" className="underline">
              Switch on site checks
            </Link>
          ) : (
            'The owner of this Podnest can switch on site checks under Servers, Alerts.'
          )}
        </p>
      )}
      <Section title="Address">
        <Panel>
          <div className="flex flex-wrap items-center gap-3">
            <div className="min-w-0 flex-1 basis-72">
              <Copy label="Address" text={addressOf(page)} />
            </div>
            {page.on && (
              <a
                href={addressOf(page)}
                target="_blank"
                rel="noreferrer"
                className={buttonLook('plain')}
              >
                Open the page
                <ExternalLink size={16} />
              </a>
            )}
          </div>
        </Panel>
      </Section>
      {page.on && <Badge page={page} />}
      <Apps page={page} mayChange={mayChange} />
      <Notes page={page} mayChange={mayChange} />
      {mayChange && <Texts page={page} />}
      {mayChange && <Remove page={page} />}
    </Screen>
  )
}

/** A picture for a README or a website. It exists only while the page is public. */
function Badge({ page }: { page: Page }) {
  const picture = badgeOf(page)
  return (
    <Section title="Badge">
      <Panel>
        <div className="flex flex-col gap-3">
          <div className="flex flex-wrap items-center gap-3">
            <img src={picture} alt="The badge of this page" height={20} className="h-5" />
            <p className="text-muted">Shows in a README or on a website whether your apps work.</p>
          </div>
          <Copy label="the Markdown" text={`[![Status](${picture})](${addressOf(page)})`} />
        </div>
      </Panel>
    </Section>
  )
}

function Switch({ page }: { page: Page }) {
  const [asking, ask] = useState(false)
  const refresh = useRefresh()
  const change = api.useMutation('patch', '/status-pages/{id}', {
    onSuccess: async (answer) => {
      offerUndo(page.on ? 'The page is switched off.' : 'The page is public now.', answer)
      await refresh()
      ask(false)
    },
  })
  const close = () => {
    change.reset()
    ask(false)
  }
  const names = page.apps.map((app) => app.name)
  const open = page.notes.filter((note) => note.kind !== 'info' && !note.over_at).length
  return (
    <>
      <Button look={page.on ? 'warn-soft' : 'go'} onClick={() => ask(true)}>
        {page.on ? 'Switch off' : 'Make it public'}
      </Button>
      {asking && (
        <Confirm
          look={page.on ? 'warn' : 'go'}
          title={page.on ? `Switch off ${page.name}?` : `Make ${page.name} public?`}
          action={page.on ? 'Switch off' : 'Make it public'}
          pending={change.isPending}
          error={change.error}
          onConfirm={() =>
            change.mutate({ params: { path: { id: page.id } }, body: { on: !page.on } })
          }
          close={close}
        >
          {page.on ? (
            <p>Visitors then see that there is no page here. Nothing is deleted.</p>
          ) : (
            <>
              <p>Everyone who has the address can then see:</p>
              <ul className="flex list-disc flex-col gap-1 pl-5">
                <li className="wrap-anywhere">
                  {names.length > 0
                    ? `whether these work, for the last 30 days: ${names.join(', ')}`
                    : 'no apps, because you did not choose any yet'}
                </li>
                <li>
                  your {page.notes.length === 1 ? 'note' : `${page.notes.length} notes`}
                  {open > 0 && `, ${open} of them open`}
                </li>
              </ul>
            </>
          )}
        </Confirm>
      )}
    </>
  )
}

function Texts({ page }: { page: Page }) {
  const [saved, setSaved] = useState(false)
  const refresh = useRefresh()
  const change = api.useMutation('patch', '/status-pages/{id}', {
    onSuccess: async (answer) => {
      offerUndo('The texts were changed.', answer)
      setSaved(true)
      setTimeout(() => setSaved(false), 1500)
      await refresh()
    },
  })
  return (
    <Section title="Name and text">
      <Panel>
        <form
          className="flex max-w-lg flex-col gap-4"
          onSubmit={(event) => {
            event.preventDefault()
            const form = new FormData(event.currentTarget)
            const body = { name: String(form.get('name')), about: String(form.get('about')) }
            change.mutate({ params: { path: { id: page.id } }, body })
          }}
        >
          <Field
            label="Name"
            name="name"
            required
            maxLength={200}
            defaultValue={page.name}
            error={change.error}
          />
          <TextArea
            label="Text below the name"
            name="about"
            rows={2}
            maxLength={500}
            spellCheck
            autoCapitalize="sentences"
            className="w-full rounded-md border border-line-strong/80 bg-page px-3 py-2"
            defaultValue={page.about}
            error={change.error}
          />
          <Problem error={change.error} fields={['name', 'about']} />
          <div>
            <Submit pending={change.isPending} done={saved}>
              Save texts
            </Submit>
          </div>
        </form>
      </Panel>
    </Section>
  )
}

function Remove({ page }: { page: Page }) {
  const [asking, ask] = useState(false)
  const navigate = useNavigate()
  const refresh = useRefresh()
  const remove = api.useMutation('delete', '/status-pages/{id}', {
    onSuccess: async (answer) => {
      offerUndo(`${page.name} was deleted.`, answer)
      // First, or this page asks for what is gone.
      await navigate({ to: '/status-pages' })
      await refresh()
    },
  })
  return (
    <Section title="Delete this page">
      <Panel>
        <div className="flex flex-wrap items-center justify-between gap-4">
          <div>
            <p>Its notes go too. Your apps stay as they are.</p>
            <p className="text-muted">You can undo it in the history.</p>
          </div>
          <Button look="danger" onClick={() => ask(true)}>
            Delete status page
          </Button>
        </div>
      </Panel>
      {asking && (
        <Confirm
          look="danger"
          title={`Delete ${page.name}?`}
          action="Delete status page"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params: { path: { id: page.id } } })}
          close={() => ask(false)}
        >
          <p>Visitors then see that there is no page here. A new page gets another address.</p>
        </Confirm>
      )}
    </Section>
  )
}
