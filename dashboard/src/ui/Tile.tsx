import { Box, Database, Layers } from 'lucide-react'
import { useState } from 'react'
import {
  siBitbucket,
  siClickhouse,
  siDocker,
  siGitea,
  siGithub,
  siGitlab,
  siMariadb,
  siMongodb,
  siMysql,
  siPostgresql,
  siRedis,
  siTurso,
} from 'simple-icons'

/** The marks of what runs in a service or where its code is. `light` ones have no own color here. */
const MARKS: Record<string, { path: string; hex?: string; part?: string }> = {
  // Its own blue is too dark on black.
  postgres: { path: siPostgresql.path, hex: '7A9BFF' },
  // Only the dolphin: the letters under it are too small to read here.
  mysql: { path: siMysql.path, hex: '7FB8E0', part: '13.8 3.4 9.9 9.45' },
  mariadb: { path: siMariadb.path },
  mongodb: siMongodb,
  redis: siRedis,
  clickhouse: siClickhouse,
  libsql: siTurso,
  github: { path: siGithub.path },
  gitlab: siGitlab,
  bitbucket: siBitbucket,
  gitea: siGitea,
  image: siDocker,
}

const sizes = {
  small: 'size-8 rounded-md',
  middle: 'size-10 rounded-md',
  large: 'size-12 rounded-lg',
}

type TileProps = {
  /** The address of an own picture, which goes before all others. */
  picture?: string
  /** The first that has a mark is drawn, such as the engine or the kind of the source. */
  of?: (string | null | undefined)[]
  /** A mark that only one area knows, such as the one of a one-click service. */
  mark?: { path: string; hex?: string; part?: string }
  /** Without a mark: its first letter, for a project or a team. */
  name?: string
  size?: keyof typeof sizes
}

/** The small square in front of a name. Its picture is only for the eye, the words say the same. */
export function Tile({ picture, of = [], mark: own, name, size = 'middle' }: TileProps) {
  // One that cannot be shown leaves its place to the mark.
  const [broken, setBroken] = useState<string>()
  const known = of.filter((one) => typeof one === 'string')
  const mark = own ?? known.map((one) => MARKS[one]).find(Boolean)
  return (
    <span
      aria-hidden="true"
      className={`grid shrink-0 place-items-center overflow-hidden border border-line-strong/60 bg-selected bg-linear-to-b from-text/5 to-transparent font-semibold ${sizes[size]}`}
    >
      {picture && picture !== broken ? (
        <img
          src={picture}
          alt=""
          onError={() => setBroken(picture)}
          className="size-full object-contain"
        />
      ) : mark ? (
        <svg
          viewBox={mark.part ?? '0 0 24 24'}
          className="size-[55%] fill-text"
          style={mark.hex ? { fill: `#${mark.hex}` } : undefined}
        >
          <path d={mark.path} />
        </svg>
      ) : name ? (
        name.slice(0, 1).toUpperCase()
      ) : (
        <Kind of={known} />
      )}
    </span>
  )
}

function Kind({ of }: { of: string[] }) {
  const look = 'size-1/2 text-muted'
  if (of.includes('database')) return <Database className={look} />
  if (of.includes('compose') || of.includes('template')) return <Layers className={look} />
  return <Box className={look} />
}
