/** One square, in pixels. */
export const CELL = 32
/** Pictures in one second. The squares come and go in steps, without fading. */
export const PER_SECOND = 10

/** Seconds until the clouds have their full size. */
export const GROWN = 0.6

/** How far the two clouds reach into the page, as parts of its width and height. */
const WIDE = 0.36
const HIGH = 0.66
/** How uneven their edge is. */
const ROUGH = 0.5
/** The place of the form in the middle, from its center to its sides. It stays free. */
const FORM = { x: 230, y: 270 }
/** Seconds in which the edge has moved on at one square. */
const SLOW = 5

const chance = (x: number, y: number, z = 0) => {
  const value = Math.sin(x * 127.1 + y * 311.7 + z * 74.7) * 43758.5453
  return value - Math.floor(value)
}

/** Goes slowly from one number to the next, for each square at its own time. */
function sway(x: number, y: number, time: number) {
  const at = time / SLOW + chance(x, y) * 9
  const step = Math.floor(at)
  const part = at - step
  const soft = part * part * (3 - 2 * part)
  return chance(x, y, step) * (1 - soft) + chance(x, y, step + 1) * soft
}

/** The squares that show at one time: a cloud in the corner on top at the right, and one opposite. */
export function squares(width: number, height: number, time: number) {
  const across = Math.ceil(width / CELL)
  const down = Math.ceil(height / CELL)
  const reach = 0.36 + 0.52 * Math.min(1, time / GROWN)
  const shown: { x: number; y: number }[] = []
  for (let y = 0; y < down; y++) {
    for (let x = 0; x < across; x++) {
      const aside = Math.abs((x + 0.5) * CELL - width / 2) - CELL / 2
      const above = Math.abs((y + 0.5) * CELL - height / 2) - CELL / 2
      if (aside < FORM.x && above < FORM.y) continue
      const right = (across - 1 - x) / (across * WIDE) + y / (down * HIGH)
      const left = x / (across * WIDE) + (down - 1 - y) / (down * HIGH)
      const near = Math.min(right, left)
      if (near + (sway(x, y, time) - 0.5) * ROUGH < reach) shown.push({ x, y })
    }
  }
  return shown
}

/** Some squares carry the shape of the logo. Which ones never changes. */
export const isMark = ({ x, y }: { x: number; y: number }) => chance(x + 0.5, y + 0.5) > 0.955
