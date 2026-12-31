import type { ImportItem } from '../../api/schema'
import { Section } from '../teams/parts'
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
    <li className="flex flex-col gap-1 px-4 py-3 contain-inline-size">
      <p className="wrap-anywhere">
        <span className="font-medium">{item.name}</span>{' '}
        <span className="text-muted">{kindInWords(item.kind)}</span>
      </p>
      {item.address && (
        <p className="text-muted wrap-anywhere">
          Other apps reach it at <span className="font-mono">{item.address}</span>
        </p>
      )}
      {vars > 0 && (
        <details>
          <summary className="cursor-pointer">
            {vars === 1 ? '1 env var' : `${vars} env vars`}
          </summary>
          <p className="font-mono text-muted wrap-anywhere">{item.env_vars.join(', ')}</p>
        </details>
      )}
      {item.scheduled_jobs?.map((job, at) => (
        <div key={at}>
          <p className="wrap-anywhere">
            Scheduled job {job.name}{' '}
            <span className="text-muted">
              ({job.schedule}, {job.time_zone})
            </span>
          </p>
          <pre className="font-mono whitespace-pre-wrap text-muted wrap-anywhere">
            {job.command}
          </pre>
        </div>
      ))}
      {item.site_rules && <Notes notes={rulesInWords(item.site_rules)} />}
      <Notes notes={item.notes} />
    </li>
  )
}

const list = 'divide-y divide-line rounded-md border border-line bg-panel'

/** What an import creates, what it leaves out, and what a person has to type in. */
export function Items({ items, warnings = [] }: { items: ImportItem[]; warnings?: string[] }) {
  const { places, leftOut, toType, notes } = sort(items)
  return (
    <>
      {toType.length > 0 && (
        <Section title="You have to do this by hand">
          <ul className={list}>
            {toType.map(({ item, note }, at) => (
              <li key={at} className="px-4 py-3 wrap-anywhere">
                <span className="font-medium">{item.name}</span>
                {item.environment && <span className="text-muted"> in {item.environment}</span>}
                <p>{note}</p>
              </li>
            ))}
          </ul>
        </Section>
      )}
      {places.map(({ project, environment, items: here }) => (
        <Section
          key={`${project}\n${environment}`}
          title={`Comes over: ${environment ? `${project}, ${environment}` : project}`}
        >
          <ul className={list}>
            {here.map((item, at) => (
              <Item key={at} item={item} />
            ))}
          </ul>
        </Section>
      ))}
      {leftOut.length > 0 && (
        <Section title="Does not come over">
          <ul className={list}>
            {leftOut.map((item, at) => (
              <Item key={at} item={item} />
            ))}
          </ul>
        </Section>
      )}
      {warnings.length + notes.length > 0 && (
        <Section title="Good to know">
          <Notes notes={[...warnings, ...notes]} />
        </Section>
      )}
    </>
  )
}
