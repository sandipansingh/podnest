import type { Answered, Said } from '../../api/schema'

/** One question, and the answer once it is there. */
export type Turn = { question: string; answer?: Answered }

// A little below what the server takes, see crates/api/src/routes/assistant.
const MOST_MESSAGES = 49
const MOST_BYTES = 90_000

const size = (text: string) => new TextEncoder().encode(text).length

/** The conversation for the server, which saves none. The oldest part is left out if needed. */
export function toSend(turns: Turn[], question: string): Said[] {
  const sent: Said[] = [{ by: 'person', text: question }]
  let bytes = size(question)
  for (const turn of turns.toReversed()) {
    if (!turn.answer) continue
    bytes += size(turn.question) + size(turn.answer.text)
    if (sent.length + 2 > MOST_MESSAGES || bytes > MOST_BYTES) break
    sent.unshift({ by: 'person', text: turn.question }, { by: 'assistant', text: turn.answer.text })
  }
  return sent
}
