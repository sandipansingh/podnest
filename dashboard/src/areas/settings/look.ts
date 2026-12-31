/** The colors that can be changed, with Podnest's own from `design/tokens.css`. */
export const COLORS = [
  { name: 'button', label: 'Buttons', own: '#ffffff' },
  { name: 'button_text', label: 'Text on buttons', own: '#000000' },
  { name: 'focus', label: 'Frame around the selected field', own: '#ffffff' },
] as const

export type Colors = Record<(typeof COLORS)[number]['name'], string>

export type Look = { name: string; logo: string | null; colors: Colors }

/** The saved look, with Podnest's own where nothing was changed. */
export function lookOf(values: Record<string, unknown>): Look {
  const saved = (values.colors ?? {}) as Partial<Colors>
  const colors = COLORS.map(({ name, own }) => [name, saved[name] ?? own])
  return {
    name: typeof values.name === 'string' ? values.name : '',
    logo: typeof values.logo === 'string' ? values.logo : null,
    colors: Object.fromEntries(colors) as Colors,
  }
}

/** Only what is different. `null` goes back to Podnest's own. */
export function changesOf(before: Look, after: Look): Record<string, unknown> {
  const changes: Record<string, unknown> = {}
  const name = after.name.trim()
  if (name !== before.name) changes.name = name || null
  if (after.logo !== before.logo) changes.logo = after.logo
  if (COLORS.some((color) => after.colors[color.name] !== before.colors[color.name])) {
    const own = COLORS.filter((color) => after.colors[color.name] !== color.own)
    const colors = own.map((color) => [color.name, after.colors[color.name]])
    changes.colors = own.length ? Object.fromEntries(colors) : null
  }
  return changes
}

function brightness(color: string): number {
  const [red = 0, green = 0, blue = 0] = [1, 3, 5].map((at) => {
    const part = Number.parseInt(color.slice(at, at + 2), 16) / 255
    return part <= 0.04045 ? part / 12.92 : ((part + 0.055) / 1.055) ** 2.4
  })
  return 0.2126 * red + 0.7152 * green + 0.0722 * blue
}

/** From 1 (the same) to 21 (black and white), as WCAG counts it. */
export function contrast(one: string, other: string): number {
  const [low = 0, high = 0] = [brightness(one), brightness(other)].toSorted((a, b) => a - b)
  return (high + 0.05) / (low + 0.05)
}

/** What will be hard to see with these colors. */
export function hardToSee(colors: Colors): string[] {
  const found: string[] = []
  if (contrast(colors.button, colors.button_text) < 4.5) {
    found.push('The text on buttons will be hard to read.')
  }
  if (contrast(colors.button, '#000000') < 3) {
    found.push('Buttons will be hard to see on the black page.')
  }
  if (contrast(colors.focus, '#000000') < 3) {
    found.push('The frame around the selected field will be hard to see on the black page.')
  }
  return found
}

export const LOGO_KINDS = ['image/png', 'image/jpeg', 'image/webp']

/** Why this file cannot be the logo. The server checks it again. */
export function logoProblem(file: { type: string; size: number }): string | undefined {
  if (!LOGO_KINDS.includes(file.type)) return 'The logo must be a PNG, JPEG or WebP picture.'
  if (file.size > 256 * 1024) return 'The logo is larger than 256 KB.'
  return undefined
}
