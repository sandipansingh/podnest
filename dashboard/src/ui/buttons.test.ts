import { expect, test } from 'vitest'

const files = import.meta.glob<string>(['../**/*.tsx', '!../**/*.test.tsx'], {
  query: '?raw',
  import: 'default',
  eager: true,
})

/** The words that a button starts with, and what its `look` has to say then. */
const RULES: [RegExp, RegExp][] = [
  [/^(Delete|Remove)( |$)/, /danger/],
  [/^(Stop|Restart)( |$)/, /warn/],
  [/^(Start(?! again| maintenance)|Deploy)( |$)/, /go/],
]

/** The tag that starts at `from`, without its content. */
function tagAt(text: string, from: number) {
  let depth = 0
  for (let at = from; at < text.length; at++) {
    if (text[at] === '{') depth++
    if (text[at] === '}') depth--
    if (text[at] === '>' && depth === 0) return text.slice(from, at + 1)
  }
  return text.slice(from)
}

/** Buttons whose words can be read from the code, with the place where they are. */
function* buttons() {
  for (const [file, text] of Object.entries(files)) {
    for (const { index } of text.matchAll(/<(Button|IconButton|Confirm|Ask)\s/g)) {
      const tag = tagAt(text, index)
      const inside = text.slice(index + tag.length).split('</Button>')[0] ?? ''
      const words =
        /\b(?:action|label)=(?:"|\{`)([^"`]+)/.exec(tag)?.[1] ??
        (tag.startsWith('<Button') ? inside.replace(/<[^>]*>/g, '').trim() : '')
      const look = /\blook=("[^"]*"|\{[^}]*\})/.exec(tag)?.[1] ?? 'main'
      yield { place: `${file}: ${words}`, words, look }
    }
  }
}

test('a button has the color of what it does', () => {
  const all = [...buttons()]
  expect(all.length).toBeGreaterThan(200)
  const wrong = all.filter(({ words, look }) =>
    RULES.some(([start, needs]) => start.test(words) && !needs.test(look)),
  )
  // Give each of these the right `look`. What they mean is written at `Button` in ui/index.tsx.
  expect(wrong.map(({ place }) => place)).toEqual([])
})
