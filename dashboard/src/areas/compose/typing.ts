/** What takes the place of a part of a text. `select` marks it afterwards. */
export type Insert = { from: number; to: number; text: string; select?: boolean }

const INDENT = '  '

/** What a key does in code, or nothing if the browser knows it better. */
export function keyIn(key: string, text: string, from: number, to: number): Insert | undefined {
  const line = text.lastIndexOf('\n', from - 1) + 1
  if (key === 'Enter') {
    const [indent] = /^[ \t]*/.exec(text.slice(line, from))!
    return indent ? { from, to, text: `\n${indent}` } : undefined
  }
  if (key !== 'Tab') return undefined
  const marked = text.slice(line, to)
  if (!text.slice(from, to).includes('\n')) return { from, to: from, text: INDENT }
  // Several lines move together. An empty one stays empty.
  return { from: line, to, text: marked.replaceAll(/^(?=[^\n])/gm, INDENT), select: true }
}
