import { Section } from '../../ui/Card'
import { List, Row } from '../../ui/Table'
import { Tile } from '../../ui/Tile'
import { markFor } from './marks'
import { partsOf } from './words'

/** What one service is made of, such as WordPress and its MariaDB. */
export function Parts({ compose }: { compose: string }) {
  const parts = partsOf(compose)
  if (parts.length === 0) return null
  return (
    <Section title="What runs in it">
      <List>
        {parts.map(({ name, image, mark }) => (
          <Row
            key={name}
            title={
              <span className="flex min-w-0 items-center gap-3">
                <Tile size="small" of={[mark]} mark={markFor(mark)} />
                <span className="min-w-0">
                  {name}
                  <code className="block font-mono text-[13px] font-normal text-muted">
                    {image}
                  </code>
                </span>
              </span>
            }
          />
        ))}
      </List>
    </Section>
  )
}
