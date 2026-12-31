const plain = (text: string) =>
  text
    .toLowerCase()
    .replaceAll(/[\s_-]+/g, ' ')
    .trim()

/** What fits to the typed text, the closest first. More than 100 help nobody. */
export function matching(all: string[], typed: string): string[] {
  const text = plain(typed)
  const starts = all.filter((one) => plain(one).startsWith(text))
  const others = all.filter((one) => !plain(one).startsWith(text) && plain(one).includes(text))
  // Without a text, whoever scrolls may see them all.
  return text ? [...starts, ...others].slice(0, 100) : starts
}
