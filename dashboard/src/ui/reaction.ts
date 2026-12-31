/** What the pods in the cabinet do: look around, hide from a password, shake their heads or jump. */
export type Mood = 'look' | 'hide' | 'no' | 'glad'
export type Reaction = { mood: Mood; text: string; tone: 'plain' | 'live' | 'failed' }

const QUESTIONS: Record<string, string> = {
  email: 'WHO IS IT?',
  username: 'WHO IS IT?',
  name: 'NICE',
  code: 'THE CODE?',
}

type Seen = {
  /** What the display says while nobody types. */
  word: string
  /** The name of the field in use. */
  field: string
  /** Whether a password is typed in. Not how long it is: people can read the display from afar. */
  typed: boolean
  status?: 'pending' | 'error' | 'success'
}

export function reaction({ word, field, typed, status }: Seen): Reaction {
  if (status === 'success') return { mood: 'glad', text: 'WELCOME', tone: 'live' }
  if (status === 'error') return { mood: 'no', text: 'TRY AGAIN', tone: 'failed' }
  if (status === 'pending') return { mood: 'look', text: '. . .', tone: 'plain' }
  if (field === 'password') {
    return { mood: 'hide', text: typed ? '*'.repeat(10) : 'EYES SHUT', tone: 'plain' }
  }
  return { mood: 'look', text: QUESTIONS[field] ?? word, tone: 'plain' }
}
