import { Link } from '@tanstack/react-router'
import { GitBranch, Globe } from 'lucide-react'
import { Suspense, useRef, useState } from 'react'
import { api } from '../../api/client'
import type { Project, Service } from '../../api/schema'
import { buttonLook, Load } from '../../ui'
import { Facts } from '../../ui/Card'
import { Status } from '../../ui/Status'
import { Choices } from '../../ui/Tabs'
import { AppTile } from '../notes/AppTile'
import { Note } from '../notes/Note'
import { useTyped } from '../../ui/typed'
import { AskBeforeLeaving, type Place } from '../../ui/unsaved'
import { KeepTyped, SidePanel } from '../../ui/Window'
import { sourceName } from '../projects/source'
import { appTabs } from '../projects/tabs'
import type { Item } from './facts'
import { markOf, shortOf, stateOf } from './more'
import { PanelDeploys } from './PanelDeploys'

/** Lines of a log need the whole page. */
const inPanel = appTabs.filter((tab) => tab.path !== 'logs')

/** The quick look at an app or a database. Its page has the same and more. */
export function ItemPanel(props: { item: Item; project: Project; close: () => void }) {
  const { item, project } = props
  const service = api.useQuery('get', '/services/{id}', { params: { path: { id: item.id } } })
  const more = { ...(service.data && { service: service.data }) }
  const state = stateOf(item, more)
  return (
    <SidePanel
      title={item.name}
      icon={<AppTile id={item.id} size="large" of={markOf(item, more)} />}
      status={state && <Status look={state.look}>{state.word}</Status>}
      actions={
        <Link to={item.to ?? '.'} className={buttonLook('plain')}>
          Open page
        </Link>
      }
      close={props.close}
    >
      <Load query={service}>
        {(found) =>
          found.kind === 'app' ? (
            <App app={found} project={project} />
          ) : (
            <Facts
              facts={[
                { title: 'Kind', value: item.what },
                ...(found.database ? [{ title: 'Version', value: found.database.version }] : []),
                { title: 'Used by', value: item.usedBy.map(({ name }) => name).join(', ') || '–' },
              ]}
            />
          )
        }
      </Load>
    </SidePanel>
  )
}

/**
 * Another card, or another environment. Closing the panel asks by itself, and so does each tab before
 * its page is left.
 */
const toOtherPanel = (now: Place, next: Place) => {
  if (now.pathname !== next.pathname) return false
  const { open, environment } = next.search
  const other = open !== undefined && open !== now.search.open
  return other || environment !== now.search.environment
}

function App({ app, project }: { app: Service; project: Project }) {
  const [chosen, choose] = useState(inPanel[0]!.path)
  const part = useRef<HTMLDivElement>(null)
  const typed = useTyped(part)
  /** The tab that was clicked while this one has text that is not saved. */
  const [next, setNext] = useState<string>()
  const tab = inPanel.find((one) => one.path === chosen) ?? inPanel[0]!
  return (
    <>
      <Note app={app} team_id={project.team_id} />
      <Choices
        label="Parts of the app"
        chosen={chosen}
        choose={(path) => (path !== chosen && typed() ? setNext(path) : choose(path))}
        choices={inPanel.map(({ path, title }) => ({ id: path, title }))}
      />
      {chosen === inPanel[0]?.path && (
        <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-2">
          {app.url && (
            <a
              href={app.url}
              target="_blank"
              rel="noreferrer"
              className="flex items-center gap-2 font-medium wrap-anywhere hover:underline"
            >
              <Globe size={16} className="text-muted" />
              {app.url.replace(/^https?:\/\//, '')}
            </a>
          )}
          <span className="flex items-center gap-2 text-muted">
            <GitBranch size={16} />
            {shortOf(sourceName(app.source))}
          </span>
        </div>
      )}
      <Suspense fallback={<p className="text-muted">Loading…</p>}>
        <div ref={part} className="contents">
          <AskBeforeLeaving away={toOtherPanel}>
            {tab.path === 'deploys' ? (
              <PanelDeploys app={app} />
            ) : (
              <tab.Component app={app} project={project} />
            )}
          </AskBeforeLeaving>
        </div>
      </Suspense>
      {next && (
        <KeepTyped
          leaves
          keep={() => setNext(undefined)}
          close={() => {
            setNext(undefined)
            choose(next)
          }}
        />
      )}
    </>
  )
}
