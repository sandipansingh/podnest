import { Link } from '@tanstack/react-router'
import { Plus } from 'lucide-react'
import { memo, useDeferredValue, useMemo, useState } from 'react'
import type { TeamTemplate, Template } from '../../api/schema'
import { buttonLook, Empty, Load, Problem, Screen } from '../../ui'
import { Card, Cards, Section } from '../../ui/Card'
import { Tools } from '../../ui/Table'
import { Choices } from '../../ui/Tabs'
import { Tile } from '../../ui/Tile'
import { useOwnTemplates, useTeamsForTemplates, useTemplates } from './data'
import { markFor } from './marks'
import { find, findOwn, groupOf, groupsOf } from './words'

export default function Templates() {
  const templates = useTemplates()
  const own = useOwnTemplates()
  const maySave = useTeamsForTemplates().length > 0
  return (
    <Screen
      title="One-click services"
      about="Ready-made programs. Those from Podnest were started and tested in the version you see."
      actions={
        maySave && (
          <Link to="/templates/own/new" className={buttonLook('main')}>
            <Plus size={16} />
            New template
          </Link>
        )
      }
    >
      <Problem error={own.error} />
      <Load query={templates}>
        {(all) =>
          all.length === 0 && !own.data?.items.length ? (
            <Empty>The list is empty. Podnest fills it when its engine starts.</Empty>
          ) : (
            <Found all={all} own={own.data?.items ?? []} />
          )
        }
      </Load>
    </Screen>
  )
}

/** The choice that shows only what the team saved itself. */
const OWN = 'own'

function Found({ all, own }: { all: Template[]; own: TeamTemplate[] }) {
  const [words, setWords] = useState('')
  const [group, setGroup] = useState('')
  // The field and the choices answer at once. The cards follow, and a newer letter stops them.
  const [lateWords, lateGroup] = [useDeferredValue(words), useDeferredValue(group)]
  const found = useMemo(
    () => (lateGroup === OWN ? [] : find(all, lateWords, lateGroup)),
    [all, lateWords, lateGroup],
  )
  const ours = useMemo(
    () => (lateGroup === '' || lateGroup === OWN ? findOwn(own, lateWords) : []),
    [own, lateWords, lateGroup],
  )
  const count = found.length + ours.length
  return (
    <>
      <Choices
        label="Kind"
        chosen={group}
        choose={setGroup}
        choices={[
          { id: '', title: 'All' },
          ...(own.length > 0 ? [{ id: OWN, title: 'Your own' }] : []),
          ...groupsOf(all).map((one) => ({ id: one, title: one })),
        ]}
      />
      <Tools label="Find a service" text={words} find={setWords}>
        <output className="px-2 text-muted tabular-nums">
          {count === 1 ? '1 service' : `${count} services`}
        </output>
      </Tools>
      {ours.length > 0 && (
        <Section title="Your own">
          <Cards label="Your own">
            {ours.map((one) => (
              <Card
                key={one.id}
                to={`/templates/${one.id}`}
                title={one.name}
                icon={<Tile name={one.name} />}
                about={<span className="line-clamp-2">{one.description}</span>}
              >
                <span>Saved by your team</span>
                <span className="tabular-nums">Version {one.version}</span>
              </Card>
            ))}
          </Cards>
        </Section>
      )}
      {ours.length > 0 && found.length > 0 && (
        <h2 className="mt-3 -mb-1 font-medium">From Podnest's list</h2>
      )}
      {count === 0 && <Empty>Nothing fits this search.</Empty>}
      {found.length > 0 && <Services found={found} />}
    </>
  )
}

/** Up to all of Podnest's list. A browser draws only the cards that are near the screen. */
const Services = memo(({ found }: { found: Template[] }) => (
  <div className="contents [&_li]:[contain-intrinsic-height:auto_7.5rem] [&_li]:[content-visibility:auto]">
    <Cards label="Services">
      {found.map((one) => (
        <Service key={one.slug} one={one} />
      ))}
    </Cards>
  </div>
))

/** One that stays in the list while somebody types is not made again. */
const Service = memo(({ one }: { one: Template }) => (
  <Card
    to={`/templates/${one.slug}`}
    title={one.name}
    icon={<Tile mark={markFor(one.slug)} name={one.name} />}
    about={<span className="line-clamp-2">{one.description}</span>}
  >
    <span>{groupOf(one)}</span>
    <span className="max-w-1/2 truncate tabular-nums">{one.version}</span>
  </Card>
))
