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

/** Which files a kind of database reads. The server tries each one before anything changes. */
export const fileHint = (engine: string | undefined) =>
  `${kinds[engine ?? ''] ?? OWN} It may be gzipped (.gz). At most 5 GB.`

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
  file: File
  /** From 0 to 1. */
  progress: (part: number) => void
  signal: AbortSignal
}

/** `fetch` cannot say how far it is, and a large file takes long. */
export function sendFile({ serviceId, storeId, file, progress, signal }: Sending): Promise<void> {
  return new Promise((resolve, reject) => {
    const request = new XMLHttpRequest()
    const query = new URLSearchParams({ store_id: storeId })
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
