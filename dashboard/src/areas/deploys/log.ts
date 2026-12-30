import { ApiError, client } from '../../api/client'
import type { LogLine } from '../../api/schema'

/**
 * Reads the build log of a deploy from its first line, until the server ends it. `show` gets the
 * lines that arrived together. `EventSource` is not used, because it hides why it was refused.
 */
export async function readLog(
  id: string,
  signal: AbortSignal,
  show: (lines: LogLine[]) => void,
  baseUrl?: string,
): Promise<void> {
  const { data } = await client.GET('/deploys/{id}/logs', {
    params: { path: { id } },
    parseAs: 'stream',
    signal,
    ...(baseUrl && { baseUrl }),
  })
  if (!data) return
  const reader = data.pipeThrough(new TextDecoderStream()).getReader()
  let rest = ''
  while (true) {
    const { done, value } = await reader.read().catch(() => {
      throw new ApiError('unreachable', 'The connection to the log was lost.')
    })
    if (done) return
    // A line end can be cut in two, so the last sign waits for the next piece.
    const events = (rest + value).replace(/\r\n/g, '\n').split('\n\n')
    rest = events.pop() ?? ''
    const lines = events.flatMap(lineOf)
    if (lines.length > 0) show(lines)
  }
}

/** The line in one event. Comments and events with a name are something else. */
function lineOf(event: string): LogLine[] {
  const fields = event.split('\n')
  if (fields.some((field) => field.startsWith('event:'))) return []
  const data = fields.filter((field) => field.startsWith('data:')).map((field) => field.slice(5))
  return data.length > 0 ? [JSON.parse(data.join('\n'))] : []
}
