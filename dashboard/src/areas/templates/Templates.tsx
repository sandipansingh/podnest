import { useState } from 'react'
import type { Template } from '../../api/schema'
import { Empty, Load, Screen } from '../../ui'
import { Card, Cards } from '../../ui/Card'
import { Tools } from '../../ui/Table'
import { Choices } from '../../ui/Tabs'
import { Tile } from '../../ui/Tile'
import { useTemplates } from './data'
import { markFor } from './marks'
import { find, groupOf, groupsOf } from './words'

export default function Templates() {
  const templates = useTemplates()
  return (
    <Screen
      title="One-click services"
      about="Ready-made programs. Each one was started and tested in the version you see."
    >
      <Load query={templates}>
        {(all) =>
          all.length === 0 ? (
            <Empty>The list is empty. Podnest fills it when its engine starts.</Empty>
          ) : (
            <Found all={all} />
          )
        }
      </Load>
    </Screen>
  )
}

function Found({ all }: { all: Template[] }) {
  const [words, setWords] = useState('')
  const [group, setGroup] = useState('')
  const found = find(all, words, group)
  return (
    <>
      <Choices
        label="Kind"
        chosen={group}
        choose={setGroup}
        choices={[
          { id: '', title: 'All' },
          ...groupsOf(all).map((one) => ({ id: one, title: one })),
        ]}
      />
      <Tools label="Find a service" text={words} find={setWords}>
        <output className="px-2 text-muted tabular-nums">
          {found.length === 1 ? '1 service' : `${found.length} services`}
        </output>
      </Tools>
      {found.length === 0 ? (
        <Empty>Nothing fits this search.</Empty>
      ) : (
        <Cards label="Services">
          {found.map((one) => (
            <Card
              key={one.slug}
              to={`/templates/${one.slug}`}
              title={one.name}
              icon={<Tile mark={markFor(one.slug)} name={one.name} />}
              about={<span className="line-clamp-2">{one.description}</span>}
            >
              <span>{groupOf(one)}</span>
              <span className="max-w-1/2 truncate tabular-nums">{one.version}</span>
            </Card>
          ))}
        </Cards>
      )}
    </>
  )
}
