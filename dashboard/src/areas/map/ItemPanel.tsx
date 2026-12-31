import { Link } from '@tanstack/react-router'
import { Suspense, useState } from 'react'
import { api } from '../../api/client'
import type { Project, Service } from '../../api/schema'
import { buttonLook, Load } from '../../ui'
import { Facts } from '../../ui/Card'
import { Status } from '../../ui/Status'
import { Choices } from '../../ui/Tabs'
import { SidePanel } from '../../ui/Window'
import { appTabs } from '../projects/tabs'
import type { Item } from './facts'

/** Lines of a log need the whole page. */
const inPanel = appTabs.filter((tab) => tab.path !== 'logs')

/** The quick look at an app or a database. Its page has the same and more. */
export function ItemPanel(props: { item: Item; project: Project; close: () => void }) {
  const { item, project } = props
  const service = api.useQuery('get', '/services/{id}', { params: { path: { id: item.id } } })
  return (
    <SidePanel
      title={item.name}
      status={item.status && <Status look={item.status.look}>{item.status.word}</Status>}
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
                { title: 'Version', value: found.database?.version ?? 'Not known' },
                { title: 'Used by', value: item.usedBy.map(({ name }) => name).join(', ') || '–' },
              ]}
            />
          )
        }
      </Load>
    </SidePanel>
  )
}

function App({ app, project }: { app: Service; project: Project }) {
  const [chosen, choose] = useState(inPanel[0]!.path)
  const tab = inPanel.find((one) => one.path === chosen) ?? inPanel[0]!
  return (
    <>
      {app.url && (
        <a
          href={app.url}
          target="_blank"
          rel="noreferrer"
          className="self-start text-muted wrap-anywhere underline hover:text-text"
        >
          {app.url}
        </a>
      )}
      <Choices
        label="Parts of the app"
        chosen={chosen}
        choose={choose}
        choices={inPanel.map(({ path, title }) => ({ id: path, title }))}
      />
      <Suspense fallback={<p className="text-muted">Loading…</p>}>
        <tab.Component app={app} project={project} />
      </Suspense>
    </>
  )
}
