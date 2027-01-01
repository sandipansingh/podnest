import './month.css'
import { useNavigate, useParams } from '@tanstack/react-router'
import { Printer } from 'lucide-react'
import { api } from '../../api/client'
import { Button, Empty, Load, Screen } from '../../ui'
import { Section } from '../../ui/Card'
import { Select } from '../../ui/fields'
import { List, Row, Table } from '../../ui/Table'
import { useProjects } from '../projects/data'
import {
  backupsText,
  countText,
  dayText,
  deploysText,
  outageText,
  summary,
  uptimeText,
} from './words'

/** The last 30 days of a project, to read, print or send as a PDF. */
export default function MonthPage() {
  const { projectId } = useParams({ strict: false }) as { projectId?: string }
  const navigate = useNavigate()
  const projects = useProjects()
  const chosen = projectId ?? projects.data?.[0]?.id
  return (
    <Screen
      title="Month on one page"
      about="The last 30 days of a project, such as for a customer. Print it, or save it as a PDF."
      actions={
        chosen && (
          <Button onClick={() => window.print()}>
            <Printer size={16} />
            Print
          </Button>
        )
      }
    >
      <Load query={projects}>
        {(all) =>
          all.length === 0 ? (
            <Empty>There is no project yet.</Empty>
          ) : (
            <>
              <div className="not-on-paper max-w-sm">
                <Select
                  label="Project"
                  value={chosen}
                  onChange={({ target }) =>
                    navigate({ to: '/month/$projectId', params: { projectId: target.value } })
                  }
                >
                  {all.map(({ id, name }) => (
                    <option key={id} value={id}>
                      {name}
                    </option>
                  ))}
                </Select>
              </div>
              {chosen && <Report key={chosen} projectId={chosen} />}
            </>
          )
        }
      </Load>
    </Screen>
  )
}

function Report({ projectId }: { projectId: string }) {
  const params = { path: { id: projectId } }
  const month = api.useQuery('get', '/projects/{id}/month', { params })
  return (
    <Load query={month}>
      {(all) => (
        <div className="month flex flex-col gap-6">
          <div>
            <h2 className="text-lg font-semibold">{all.project_name}</h2>
            <p className="text-muted">
              {dayText(all.from)} to {dayText(all.until)}
            </p>
            <p className="mt-2">{summary(all)}</p>
          </div>
          <Table
            label="Apps and databases"
            rows={all.services}
            id={({ id }) => id}
            empty="This project has no app and no database."
            columns={[
              {
                title: 'Name',
                cell: ({ name, environment_name }) => (
                  <>
                    <span className="block wrap-anywhere">{name}</span>
                    <span className="block font-normal text-muted">{environment_name}</span>
                  </>
                ),
              },
              { title: 'Uptime', cell: uptimeText },
              { title: 'New versions', cell: deploysText },
              { title: 'Backups', cell: backupsText },
              { title: 'Visitors', right: true, cell: ({ visitors }) => countText(visitors) },
              { title: 'Page views', right: true, cell: ({ views }) => countText(views) },
            ]}
          />
          <Section title="Outages">
            {all.outages.length === 0 ? (
              <p className="text-muted">Podnest noticed none.</p>
            ) : (
              <List label="Outages">
                {all.outages.map((outage) => (
                  <Row
                    key={`${outage.from} ${outage.service_name} ${outage.rule}`}
                    title={outageText(outage)}
                    about={new Date(outage.from).toLocaleString('en', {
                      dateStyle: 'medium',
                      timeStyle: 'short',
                    })}
                  />
                ))}
              </List>
            )}
            {all.more_outages > 0 && <p className="text-muted">And {all.more_outages} more.</p>}
          </Section>
          <p className="text-muted">
            Uptime is the part of the checks that got an answer, one each minute. Visitors are
            counted once a day.
          </p>
        </div>
      )}
    </Load>
  )
}
