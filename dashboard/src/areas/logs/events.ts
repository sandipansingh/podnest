/** One server-sent event. */
export type LiveEvent = { id: string | undefined; name: string; data: string }

/**
 * Reads server-sent events as they arrive. The browser's own `EventSource` does not tell why the
 * server refused, such as a missing permission.
 */
export async function* readEvents(body: ReadableStream<Uint8Array<ArrayBuffer>>) {
  const reader = body.pipeThrough(new TextDecoderStream()).getReader()
  let waiting = ''
  let id: string | undefined
  let name = 'message'
  let data: string[] = []
  try {
    for (;;) {
      const { done, value } = await reader.read()
      if (done) return
      waiting += value
      // A "\r" at the end may be the first half of a "\r\n".
      const complete = Math.max(
        waiting.lastIndexOf('\n'),
        waiting.lastIndexOf('\r', waiting.length - 2),
      )
      if (complete < 0) continue
      const rows = waiting.slice(0, complete + 1).split(/\r\n|\n|\r/)
      rows.pop()
      waiting = waiting.slice(complete + 1)

      const events: LiveEvent[] = []
      for (const row of rows) {
        if (row === '') {
          if (data.length > 0) events.push({ id, name, data: data.join('\n') })
          name = 'message'
          data = []
          continue
        }
        const colon = row.indexOf(':')
        const field = colon < 0 ? row : row.slice(0, colon)
        const text = colon < 0 ? '' : row.slice(colon + 1).replace(/^ /, '')
        if (field === 'data') data.push(text)
        else if (field === 'event') name = text
        else if (field === 'id') id = text
      }
      if (events.length > 0) yield events
    }
  } finally {
    // Closes the connection if nobody reads on.
    await reader.cancel().catch(() => undefined)
  }
}
