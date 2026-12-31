import type { ImportItem } from '../../api/schema'
import { Panel, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { focus } from '../../ui/fields'
import { List, Row } from '../../ui/Table'
import { Tile } from '../../ui/Tile'
import { kindInWords, rulesInWords, sort } from './found'

function Notes({ notes }: { notes: string[] }) {
  if (notes.length === 0) return null
  return (
    <ul className="list-disc pl-5 text-muted wrap-anywhere">
      {notes.map((note, at) => (
        <li key={at}>{note}</li>
      ))}
    </ul>
  )
}

function Item({ item }: { item: ImportItem }) {
  const vars = item.env_vars.length
  return (
    <li className="flex items-start gap-3 px-4 py-3">
      <Tile of={[item.kind]} size="small" />
      <div className="flex min-w-0 flex-1 flex-col gap-2">
        <div>
          <p className="font-medium wrap-anywhere">{item.name}</p>
          <p className="text-muted wrap-anywhere">
            <span className="inline-block first-letter:uppercase">{kindInWords(item.kind)}</span>
            {item.address && (
              <>
                . Other apps reach it at <span className="font-mono">{item.address}</span>
              </>
            )}
          </p>
        </div>
        {vars > 0 && (
          <details>
            <summary className="cursor-pointer">
              {vars === 1 ? '1 env var' : `${vars} env vars`}
            </summary>
            <p className="font-mono text-muted wrap-anywhere">{item.env_vars.join(', ')}</p>
          </details>
        )}
        {item.scheduled_jobs?.map((job, at) => (
          <div key={at} className="flex flex-col gap-1">
            <p className="wrap-anywhere">
              Scheduled job {job.name}{' '}
              <span className="text-muted">
                ({job.schedule}, {job.time_zone})
              </span>
            </p>
            <pre className="rounded-sm border border-line bg-page px-3 py-2 font-mono whitespace-pre-wrap text-muted wrap-anywhere">
              {job.command}
            </pre>
          </div>
        ))}
        {item.site_rules && <Notes notes={rulesInWords(item.site_rules)} />}
        <Notes notes={item.notes} />
      </div>
    </li>
  )
}

/** Why the import did not start. It scrolls up to it, as the button below a long list is far away. */
export function Refused({ error }: { error: unknown }) {
  if (!error) return null
  return (
    <div ref={focus} tabIndex={-1} className="outline-none">
      <Problem error={error} />
    </div>
  )
}

/** What an import creates, what it leaves out, and what a person has to type in. */
export function Items({ items, warnings = [] }: { items: ImportItem[]; warnings?: string[] }) {
  const { places, leftOut, toType, notes } = sort(items)
  return (
    <>
      {toType.length > 0 && (
        <Section title="You have to do this by hand">
          <List>
            {toType.map(({ item, note }, at) => (
              <Row
                key={at}
                title={
                  <>
                    {item.name}
                    {item.environment && (
                      <span className="font-normal text-muted"> in {item.environment}</span>
                    )}
                  </>
                }
                about={note}
              />
            ))}
          </List>
        </Section>
      )}
      {places.map(({ project, environment, items: here }) => (
        <Section
          key={`${project}\n${environment}`}
          title={`Comes over: ${environment ? `${project}, ${environment}` : project}`}
        >
          <List>
            {here.map((item, at) => (
              <Item key={at} item={item} />
            ))}
          </List>
        </Section>
      ))}
      {leftOut.length > 0 && (
        <Section title="Does not come over">
          <List>
            {leftOut.map((item, at) => (
              <Item key={at} item={item} />
            ))}
          </List>
        </Section>
      )}
      {warnings.length + notes.length > 0 && (
        <Section title="Good to know">
          <Panel>
            <Notes notes={[...warnings, ...notes]} />
          </Panel>
        </Section>
      )}
    </>
  )
}
