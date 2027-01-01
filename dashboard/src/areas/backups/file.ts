import { ApiError } from '../../api/client'

/** What the server accepts at most. */
export const LARGEST_FILE = 5 * 1024 ** 3

const PG = 'A file of pg_dump: plain SQL, or the formats custom and tar.'
const SQL = 'A file of mysqldump or mariadb-dump, with one database in it.'
const RDB =
  'A dump.rdb file of the same kind of server, or a backup that you downloaded from Podnest.'
const OWN = 'Only a backup that you downloaded from Podnest.'

const kinds: Record<string, string> = {
  postgres: PG,
  mysql: SQL,
  mariadb: SQL,
  mongodb: 'A file of mongodump --archive, with one database in it.',
  redis: RDB,
  valkey: RDB,
  keydb: RDB,
  dragonfly: OWN,
  libsql: OWN,
  clickhouse: 'A backup that you downloaded from Podnest, of a database with the same name.',
}

/** The kind of a database inside a project, from its name for people. */
export const kindOf = (engine: string) =>
  engine === 'PostgreSQL' ? 'postgres' : engine.toLowerCase()

/** Which files a kind of database reads. The server tries each one before anything changes. */
export const fileHint = (engine: string | undefined) =>
  `${kinds[engine ?? ''] ?? OWN} It may be gzipped (.gz). At most 5 GB.`

type Reads = { what: string; command?: string }

const GZIPPED = 'It is SQL text, packed with gzip.'
const snapshot = (program: string): Reads => ({
  what: 'It is a snapshot (RDB), not text. A server reads it at its start, as dump.rdb in its data folder. To look at it:',
  command: `${program} backup.rdb`,
})

/** What a downloaded file is, and how to read it without Podnest. A test asks for every kind. */
const reads: Record<string, Reads> = {
  postgres: {
    what: 'It is in the custom format of pg_dump, not text, so an editor shows strange characters. To turn it into SQL:',
    command: 'pg_restore -f backup.sql backup.dump',
  },
  mysql: { what: `${GZIPPED} To load it:`, command: 'gunzip -c backup.sql.gz | mysql my_database' },
  mariadb: {
    what: `${GZIPPED} To load it:`,
    command: 'gunzip -c backup.sql.gz | mariadb my_database',
  },
  mongodb: {
    what: 'It is an archive of mongodump, packed with gzip. To load it:',
    command: 'mongorestore --gzip --archive=backup.archive.gz',
  },
  redis: snapshot('redis-check-rdb'),
  valkey: snapshot('valkey-check-rdb'),
  keydb: snapshot('keydb-check-rdb'),
  dragonfly: { what: 'It is a snapshot (RDB) of Dragonfly, not text. Load it into Podnest again.' },
  clickhouse: {
    what: "It is a backup of ClickHouse in a zip file. To load it, put it into the server's folder for backups:",
    command: "RESTORE DATABASE my_database FROM File('backup.zip')",
  },
  sqlite: {
    what: 'It is the whole database in one file. To open it:',
    command: 'sqlite3 backup.db',
  },
  libsql: { what: 'It is SQL text. To load it:', command: 'sqlite3 new.db < backup.sql' },
}

/** Nothing if the service is gone, because then nobody knows what the file is. */
export function readHint(
  source: { kind: string; engine?: string | undefined; part?: string | undefined } | undefined,
): Reads | undefined {
  if (!source) return undefined
  if (source.part) {
    return {
      what: "It is a file of the database's own program: .dump of pg_dump, .sql.gz of mysqldump or mariadb-dump, .archive.gz of mongodump. If the server holds several databases, it is a .zip file with one for each.",
    }
  }
  if (source.kind === 'database') return reads[source.engine ?? '']
  return {
    what: 'It is a tar archive with a folder for each volume. To unpack it:',
    command: 'tar -xf backup.tar',
  }
}

export const downloadUrl = (id: string) => `/api/v1/backups/${encodeURIComponent(id)}/download`

/** Lets the browser save it by itself, as a large file does not fit into the memory of a page. */
export function saveFile(url: string) {
  const link = document.createElement('a')
  link.href = url
  link.download = ''
  link.click()
}

type Sending = {
  serviceId: string
  storeId: string
  /** One database inside a project, and the name of the one in its server, if there are several. */
  part?: string | undefined
  database?: string | undefined
  file: File
  /** From 0 to 1. */
  progress: (part: number) => void
  signal: AbortSignal
}

/** `fetch` cannot say how far it is, and a large file takes long. */
export function sendFile(sending: Sending): Promise<void> {
  const { serviceId, storeId, part, database, file, progress, signal } = sending
  return new Promise((resolve, reject) => {
    const request = new XMLHttpRequest()
    const query = new URLSearchParams({
      store_id: storeId,
      ...(part && { part }),
      ...(database && { database }),
    })
    request.open(
      'POST',
      `/api/v1/databases/${encodeURIComponent(serviceId)}/backup-from-file?${query}`,
    )
    request.setRequestHeader('Content-Type', 'application/octet-stream')
    request.upload.onprogress = ({ loaded, total }) => progress(total > 0 ? loaded / total : 0)
    request.onload = () => {
      if (request.status >= 200 && request.status < 300) resolve()
      else reject(problemOf(request.responseText))
    }
    request.onerror = () => reject(problemOf(''))
    request.onabort = () => reject(new ApiError('stopped', 'The upload was stopped.'))
    signal.addEventListener('abort', () => request.abort())
    request.send(file)
  })
}

export function problemOf(answer: string): ApiError {
  try {
    const { code, message, field } = JSON.parse(answer).error
    if (typeof message === 'string') return new ApiError(code, message, field ?? undefined)
  } catch {
    // Not an answer of Podnest, such as the page of a proxy that refuses large files.
  }
  return new ApiError(
    'unreachable',
    'The file did not arrive. Try again. If it fails each time, something between you and Podnest may refuse large files.',
  )
}
