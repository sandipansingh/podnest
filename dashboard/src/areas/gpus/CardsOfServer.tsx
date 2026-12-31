import { Link } from '@tanstack/react-router'
import { Gpu, RefreshCw, TriangleAlert } from 'lucide-react'
import { Fragment, useEffect, useState } from 'react'
import { siNvidia } from 'simple-icons'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { GpusOfServer, ServerDetails, UsedCard } from '../../api/schema'
import { Button, Load, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { useNow } from '../../ui/now'
import { Status } from '../../ui/Status'
import { type Column, List, Row, Table } from '../../ui/Table'
import { Tile } from '../../ui/Tile'
import { ago } from '../deploys/words'
import { withLinks } from '../projects/gpus'
import { useSubjects } from '../servers/data'
import { Box, Details } from '../servers/parts'
import { mayChange } from '../servers/tabs'
import { stateOf } from './words'

/** Engine gives up on a card that hangs after two minutes. */
const LONGEST = 150_000

/** Which graphics cards a server has, which app uses which, and what is missing. */
export default function CardsOfServer({ server }: { server: ServerDetails }) {
  const { gpus, look, waiting, late } = useCards(server.id)
  const can = useCan()
  const may = mayChange(can, server)
  const busy = look.isPending || waiting
  const button = (words: string, short = false) => (
    <Button look="plain" disabled={busy} onClick={look.run}>
      <RefreshCw size={16} className={busy ? 'motion-safe:animate-spin' : ''} />
      <span className={short ? 'max-md:sr-only' : ''}>{words}</span>
    </Button>
  )
  return (
    <Load query={gpus}>
      {(found) => (
        <>
          <Box
            title="On this server"
            icon={Gpu}
            about={<State found={found} waiting={waiting} />}
            actions={may && found.looked_at && button('Look again', true)}
          >
            <Found found={found} />
            {may && !found.looked_at && <div className="mt-4">{button('Look for cards')}</div>}
            <div className="mt-4 empty:hidden">
              <Problem
                error={
                  late ? new Error('The server gave no answer yet. Please look again.') : look.error
                }
              />
            </div>
          </Box>
          {found.problem && found.cards.length > 0 && <Missing text={found.problem} />}
          {found.cards.length > 0 && <Cards cards={found.cards} />}
          <GoodToKnow />
        </>
      )}
    </Load>
  )
}

function useCards(id: string) {
  const params = { path: { id } }
  // What was known when somebody asked to look, until something newer is there.
  const [asked, setAsked] = useState<{ before: number | null | undefined }>()
  const [late, setLate] = useState(false)
  const gpus = api.useQuery(
    'get',
    '/servers/{id}/gpus',
    { params },
    {
      refetchInterval: ({ state }) =>
        asked && state.data?.looked_at === asked.before ? 2_000 : false,
    },
  )
  const waiting = asked !== undefined && gpus.data?.looked_at === asked.before
  useEffect(() => {
    if (!waiting) return
    const timer = setTimeout(() => {
      setAsked(undefined)
      setLate(true)
    }, LONGEST)
    return () => clearTimeout(timer)
  }, [waiting])
  const { mutate, isPending, error } = api.useMutation('post', '/servers/{id}/gpus/look', {
    onSuccess: () => {
      setLate(false)
      setAsked({ before: gpus.data?.looked_at })
    },
  })
  return { gpus, look: { run: () => mutate({ params }), isPending, error }, waiting, late }
}

function State({ found, waiting }: { found: GpusOfServer; waiting: boolean }) {
  const { word, look } = waiting ? { word: 'Looking', look: 'building' as const } : stateOf(found)
  return (
    <Status look={look} announce={word}>
      {word}
    </Status>
  )
}

function Found({ found: { looked_at, driver, problem, cards } }: { found: GpusOfServer }) {
  const now = useNow()
  if (!looked_at) {
    return (
      <p className="text-muted">
        Podnest looks for cards when an app that needs one starts, or when you ask it to.
      </p>
    )
  }
  const at = <span title={new Date(looked_at).toLocaleString()}>{ago(looked_at, now)}</span>
  if (cards.length === 0) {
    return (
      <p className="text-muted">
        {problem ?? 'This server has no NVIDIA card.'} Looked {at}.
      </p>
    )
  }
  return (
    <Details
      items={[
        { title: 'Cards', value: cards.length },
        { title: 'NVIDIA driver', value: driver ?? 'Missing' },
        { title: 'Looked', value: at },
      ]}
    />
  )
}

const Missing = ({ text }: { text: string }) => (
  <p className="flex gap-3 rounded-lg border border-line bg-panel px-5 py-4 shadow-card">
    <TriangleAlert size={20} className="shrink-0 text-building" />
    <span className="min-w-0 wrap-anywhere">
      {withLinks(text).map(({ text: part, href }) =>
        href ? (
          <a key={part} href={href} target="_blank" rel="noreferrer" className="underline">
            NVIDIA's guide
          </a>
        ) : (
          <Fragment key={part}>{part}</Fragment>
        ),
      )}
    </span>
  </p>
)

function Cards({ cards }: { cards: UsedCard[] }) {
  const places = useSubjects()
  const columns: Column<UsedCard>[] = [
    {
      title: 'Card',
      cell: ({ name, bus }) => (
        <span className="flex items-center gap-3">
          <Tile mark={siNvidia} size="small" />
          <span className="min-w-0">
            <span className="block">{name}</span>
            <span className="block font-mono text-[13px] font-normal text-muted">{bus}</span>
          </span>
        </span>
      ),
    },
    {
      title: 'Used by',
      cell: ({ apps }) =>
        apps.length === 0 ? (
          <span className="text-muted">None of your apps</span>
        ) : (
          <ul>
            {apps.map(({ id, name }) => {
              const to = places.get(id)?.to
              return (
                <li key={id} className="wrap-anywhere">
                  {to ? (
                    <Link to={to} className="underline-offset-4 hover:underline">
                      {name}
                    </Link>
                  ) : (
                    name
                  )}
                </li>
              )
            })}
          </ul>
        ),
    },
  ]
  return (
    <Section title="Cards" about="An app keeps its cards from one deploy to the next.">
      <Table label="Graphics cards" rows={cards} id={({ bus }) => bus} columns={columns} empty="" />
    </Section>
  )
}

const GoodToKnow = () => (
  <Section title="Good to know">
    <List label="Good to know">
      <Row
        title="Give an app a card"
        about="Open the settings of the app and say how many cards it needs. It gets them with its next deploy."
      />
      <Row
        title="Apps can share a card"
        about="Podnest gives out the least used card first. Apps on the same card share its memory, without a limit for each."
      />
      <Row
        title="What does not work"
        about="Cards of other makers than NVIDIA, databases, Docker Compose projects and previews."
      />
      <Row
        title="Experimental"
        about="This was not tried with a real card yet. Please tell us if something does not work."
      />
    </List>
  </Section>
)
