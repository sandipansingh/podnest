import { Plus, X } from 'lucide-react'
import { useId, useState } from 'react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { AppPort, PortProtocol, Project, Service, WantedPort } from '../../api/schema'
import { Button, Load, Panel, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { offerUndo } from '../../ui/changes'
import { Dropdown } from '../../ui/Dropdown'
import { box } from '../../ui/fields'
import { useAskFirst } from './AskFirst'
import { useRefresh } from './data'

/** Ports of the server that lead to an app which is not a website. */
export function Ports({ app, project }: { app: Service; project: Project }) {
  const can = useCan()
  const ports = api.useQuery('get', '/services/{id}/ports', { params: { path: { id: app.id } } })
  const mayEdit = can('services.update', { ...app, team_id: project.team_id })
  return (
    <Section
      title="Ports"
      about="For an app that is not a website, such as a game or a mail server. A website needs none: its domain leads to it. An app on several servers opens them only on its main server."
    >
      <Panel>
        <Load query={ports}>
          {(saved) => (
            <div className="flex flex-col gap-5">
              {saved.problem && (
                <p
                  role="alert"
                  className="rounded-md border border-building/30 bg-building-bg px-4 py-3 wrap-anywhere"
                >
                  The app runs without its ports. {saved.problem}
                </p>
              )}
              <Form
                key={JSON.stringify(saved.ports)}
                app={app}
                saved={saved.ports}
                mayEdit={mayEdit}
              />
            </div>
          )}
        </Load>
      </Panel>
    </Section>
  )
}

type Line = {
  key: number
  container: string
  server: string
  protocol: PortProtocol
  localOnly: boolean
}

const lineOf = (port: AppPort, key: number): Line => ({
  key,
  container: String(port.container),
  server: String(port.server),
  protocol: port.protocol,
  localOnly: port.local_only ?? false,
})

const wantedOf = ({ container, server, protocol, localOnly }: Line): WantedPort => ({
  container: Number(container),
  protocol,
  local_only: localOnly,
  ...(server && { server: Number(server) }),
})

function Form({ app, saved, mayEdit }: { app: Service; saved: AppPort[]; mayEdit: boolean }) {
  const [lines, setLines] = useState(() => saved.map(lineOf))
  const refresh = useRefresh()
  const { ask, pending, error, question } = useAskFirst({
    title: lines.length > 0 ? 'Open these ports?' : 'Close all ports of this app?',
    action: 'Save ports',
    send: async (ports: WantedPort[], plan) => {
      const params = { path: { id: app.id }, query: { plan } }
      return (await client.PUT('/services/{id}/ports', { params, body: { ports } })).data
    },
    done: async (answer) => {
      offerUndo('The ports were saved.', answer)
      await refresh()
    },
  })
  const change = (key: number, part: Partial<Line>) =>
    setLines(lines.map((line) => (line.key === key ? { ...line, ...part } : line)))
  const add = () => {
    const key = Math.max(-1, ...lines.map((line) => line.key)) + 1
    setLines([...lines, { key, container: '', server: '', protocol: 'tcp', localOnly: false }])
  }
  const same =
    JSON.stringify(lines.map(wantedOf)) === JSON.stringify(saved.map(lineOf).map(wantedOf))
  return (
    <>
      <form
        className="flex flex-col gap-4"
        onSubmit={(event) => {
          event.preventDefault()
          if (!same) ask(lines.map(wantedOf))
        }}
      >
        <fieldset disabled={!mayEdit} className="flex min-w-0 flex-col gap-4">
          {lines.length === 0 && <p className="text-muted">This app has no ports.</p>}
          {lines.map((line, at) => (
            <OnePort
              key={line.key}
              line={line}
              number={at + 1}
              change={(part) => change(line.key, part)}
              remove={() => setLines(lines.filter(({ key }) => key !== line.key))}
            />
          ))}
          {lines.some((line) => line.localOnly) && (
            <p className="text-muted">
              Programs on the server reach a port that is open to only this server at 127.0.0.1. You
              reach it from your computer through an SSH tunnel.
            </p>
          )}
          <Problem error={error} />
          {mayEdit && (
            <div className="flex flex-wrap gap-2">
              <Button look="plain" onClick={add}>
                <Plus size={16} />
                Add port
              </Button>
              {!same && (
                <Button type="submit" look="plain" disabled={pending}>
                  Save ports
                </Button>
              )}
            </div>
          )}
        </fieldset>
      </form>
      {question}
    </>
  )
}

type OneProps = {
  line: Line
  number: number
  change: (part: Partial<Line>) => void
  remove: () => void
}

function OnePort({ line, number, change, remove }: OneProps) {
  const kind = useId()
  const openTo = useId()
  return (
    <fieldset
      aria-label={`Port ${number}`}
      className="flex flex-wrap items-end gap-3 max-md:border-b max-md:border-line max-md:pb-4"
    >
      <PortNumber
        label="In the app"
        required
        value={line.container}
        change={(container) => change({ container })}
      />
      <PortNumber
        label="On the server"
        placeholder="A free one"
        value={line.server}
        change={(server) => change({ server })}
      />
      <div className="flex w-28 flex-col gap-2">
        <label htmlFor={kind} className="font-medium">
          Kind
        </label>
        <Dropdown
          id={kind}
          className={`h-10 ${box}`}
          value={line.protocol}
          onChange={(event) => change({ protocol: event.target.value as PortProtocol })}
        >
          <option value="tcp">TCP</option>
          <option value="udp">UDP</option>
        </Dropdown>
      </div>
      <div className="flex w-44 flex-col gap-2">
        <label htmlFor={openTo} className="font-medium">
          Open to
        </label>
        <Dropdown
          id={openTo}
          className={`h-10 ${box}`}
          value={line.localOnly ? 'server' : 'everyone'}
          onChange={(event) => change({ localOnly: event.target.value === 'server' })}
        >
          <option value="everyone">Everyone</option>
          <option value="server">Only this server</option>
        </Dropdown>
      </div>
      <Button
        look="danger-soft"
        className="h-10"
        aria-label={`Remove port ${number}`}
        onClick={remove}
      >
        <X size={16} />
      </Button>
    </fieldset>
  )
}

function PortNumber(props: {
  label: string
  value: string
  change: (value: string) => void
  placeholder?: string
  required?: boolean
}) {
  const id = useId()
  return (
    <div className="flex w-36 flex-col gap-2">
      <label htmlFor={id} className="font-medium">
        {props.label}
      </label>
      <input
        id={id}
        type="number"
        min={1}
        max={65535}
        required={props.required}
        placeholder={props.placeholder}
        className={`h-10 ${box}`}
        value={props.value}
        onChange={(event) => props.change(event.target.value)}
      />
    </div>
  )
}
