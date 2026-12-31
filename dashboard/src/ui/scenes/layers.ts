import { type Draw, green, smooth, white } from './Scene'

/** What stands on a layer. `at` is its place, from -3 to 3. */
type Tile = { at: [x: number, y: number]; icon: Icon }
type Icon = 'globe' | 'box' | 'data' | 'server' | 'clock' | 'lock'

/** Drawn on a square of 24. */
const ICONS: Record<Icon, Path2D | string> = {
  globe: 'M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18M3 12h18M12 3c5 5 5 13 0 18M12 3c-5 5-5 13 0 18',
  box: 'M12 3l8 4.5v9L12 21l-8-4.500v-9ZM4 7.500l8 4.500l8-4.500M12 12v9',
  data: 'M4 6c0-4 16-4 16 0s-16 4-16 0M4 6v12c0 4 16 4 16 0V6M4 12c0 4 16 4 16 0',
  server: 'M4 4h16v7H4ZM4 13h16v7H4ZM7.500 7.500h.1M7.500 16.500h.1',
  clock: 'M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18M12 7v5l3 2',
  lock: 'M5 11h14v10H5ZM8 11V7c0-5 8-5 8 0v4',
}
const pathOf = (icon: Icon): Path2D => {
  const found = ICONS[icon]
  if (typeof found !== 'string') return found
  const path = new Path2D(found)
  ICONS[icon] = path
  return path
}

/** From the bottom up: what the server keeps, the apps, and the addresses people open. */
const LAYERS: { z: number; tiles: Tile[] }[] = [
  {
    z: 0,
    tiles: [
      { at: [-1.7, -1.7], icon: 'data' },
      { at: [1.7, -1.7], icon: 'data' },
      { at: [-1.7, 1.7], icon: 'server' },
      { at: [1.7, 1.7], icon: 'data' },
    ],
  },
  {
    z: 3.1,
    tiles: [
      { at: [-1.7, -1.7], icon: 'box' },
      { at: [1.7, -1.7], icon: 'box' },
      { at: [0, 0], icon: 'clock' },
      { at: [-1.7, 1.7], icon: 'box' },
      { at: [1.7, 1.7], icon: 'box' },
    ],
  },
  {
    z: 6.2,
    tiles: [
      { at: [-1.7, -1.7], icon: 'globe' },
      { at: [0, 0], icon: 'lock' },
      { at: [1.7, 1.7], icon: 'globe' },
    ],
  },
]

/** The ways that signals take, as places on the layers from the top down. */
const WAYS: [x: number, y: number, z: number][][] = [
  [
    [-1.7, -1.7, 6.2],
    [-1.7, -1.7, 3.1],
    [-1.7, -1.7, 0],
  ],
  [
    [1.7, 1.7, 6.2],
    [1.7, 1.7, 3.1],
    [1.7, 1.7, 0],
  ],
  [
    [0, 0, 6.2],
    [0, 0, 3.1],
    [1.7, 0, 3.1],
    [1.7, -1.7, 3.1],
    [1.7, -1.7, 0],
  ],
  [
    [0, 0, 6.2],
    [0, 0, 3.1],
    [-1.7, 0, 3.1],
    [-1.7, 1.7, 3.1],
    [-1.7, 1.7, 0],
  ],
]
const LOOP = 7.2
const HALF = 3.1
const TILE = 0.72
const THICK = 0.2

/** Three glass layers in the air, joined by threads on which signals run down. */
export const layers: Draw = (context, { width, height }, time) => {
  const unit = Math.min(width / 9.6, height / 12.4)
  const turn = Math.PI / 4 + Math.sin(time * 0.16) * 0.09
  const [sin, cos] = [Math.sin(turn), Math.cos(turn)]
  const flat = 0.5
  const middle = [width / 2, height / 2 + unit * 2.75] as const
  const place = (x: number, y: number, z: number) =>
    [
      middle[0] + (x * cos - y * sin) * unit,
      middle[1] + (x * sin + y * cos) * flat * unit - z * unit * 0.86,
    ] as const
  /** Everything drawn in it lies on the ground at that place. */
  const lay = (x: number, y: number, z: number, scale: number) => {
    const [left, top] = place(x, y, z)
    const size = unit * scale
    context.transform(cos * size, sin * flat * size, -sin * size, cos * flat * size, left, top)
  }
  const slab = (x: number, y: number, z: number, half: number, round: number, scale = 1) => {
    context.save()
    lay(x, y, z, scale)
    context.beginPath()
    context.roundRect(-half, -half, half * 2, half * 2, round)
    context.restore()
  }

  const glow = context.createRadialGradient(
    width / 2,
    height * 0.47,
    0,
    width / 2,
    height * 0.47,
    Math.max(width, height) * 0.6,
  )
  glow.addColorStop(0, white(0.1))
  glow.addColorStop(0.5, white(0.03))
  glow.addColorStop(1, white(0))
  context.fillStyle = glow
  context.fillRect(0, 0, width, height)

  // Where each signal is now, and how bright the tiles are that it has just passed.
  const lit = new Map<string, number>()
  const runs = WAYS.map((way, index) => {
    const at = ((time + (index * LOOP) / WAYS.length) % LOOP) / LOOP
    const lengths = way.slice(1).map((to, i) => {
      const from = way[i]!
      return Math.hypot(to[0] - from[0], to[1] - from[1], to[2] - from[2])
    })
    const all = lengths.reduce((sum, one) => sum + one, 0)
    const now = at * 1.45 * all
    let passed = 0
    for (const [i, stop] of way.entries()) {
      const since = now - passed
      const light = since < 0 ? 0 : Math.exp(-since * 0.55)
      const key = stop.join()
      lit.set(key, Math.max(lit.get(key) ?? 0, light))
      passed += lengths[i] ?? 0
    }
    return { way, lengths, now }
  })
  const along = ({ way, lengths }: (typeof runs)[number], distance: number) => {
    let left = distance
    for (const [i, length] of lengths.entries()) {
      if (left <= length) {
        const [from, to, part] = [way[i]!, way[i + 1]!, left / length]
        return from.map((value, axis) => value + (to[axis]! - value) * part) as [
          number,
          number,
          number,
        ]
      }
      left -= length
    }
    return undefined
  }

  for (const [index, { z, tiles }] of LAYERS.entries()) {
    // The shadow on the layer below makes the space between them.
    const [, centre] = place(0, 0, z)
    slab(0, 0, z - THICK, HALF, 0.55)
    context.fillStyle = '#050506'
    context.fill()
    context.strokeStyle = white(0.1)
    context.lineWidth = 1
    context.stroke()
    slab(0, 0, z, HALF, 0.55)
    const reach = HALF * 1.42 * unit
    const glass = context.createLinearGradient(
      middle[0] - reach,
      centre - reach * 0.5,
      middle[0] + reach,
      centre + reach * 0.5,
    )
    glass.addColorStop(0, `rgb(38 38 42 / ${0.94 - index * 0.1})`)
    glass.addColorStop(0.55, `rgb(16 16 18 / ${0.94 - index * 0.1})`)
    glass.addColorStop(1, `rgb(9 9 10 / ${0.94 - index * 0.1})`)
    context.fillStyle = glass
    context.fill()
    const rim = context.createLinearGradient(middle[0] - reach, 0, middle[0] + reach, 0)
    rim.addColorStop(0, white(0.42))
    rim.addColorStop(0.5, white(0.2))
    rim.addColorStop(1, white(0.1))
    context.strokeStyle = rim
    context.stroke()

    context.save()
    context.clip()
    context.strokeStyle = white(0.05)
    context.beginPath()
    for (let line = -3; line <= 3; line += 0.6) {
      for (const [from, to] of [
        [place(line, -HALF, z), place(line, HALF, z)],
        [place(-HALF, line, z), place(HALF, line, z)],
      ] as const) {
        context.moveTo(...from)
        context.lineTo(...to)
      }
    }
    context.stroke()
    context.restore()

    // The part of a way that lies on this layer.
    context.strokeStyle = white(0.22)
    context.lineWidth = 1.2
    for (const way of WAYS) {
      context.beginPath()
      for (const [i, to] of way.entries()) {
        const from = way[i - 1]
        if (!from || from[2] !== z || to[2] !== z) continue
        context.moveTo(...place(...from))
        context.lineTo(...place(...to))
      }
      context.stroke()
    }

    for (const { at, icon } of tiles.toSorted((a, b) => a.at[0] + a.at[1] - b.at[0] - b.at[1])) {
      const light = lit.get([...at, z].join()) ?? 0
      const top = z + 0.34
      if (light > 0.02) {
        // A ring that runs out on the glass.
        const spread = 1 - light
        slab(at[0], at[1], z + 0.01, TILE + spread * 0.9, 0.3 + spread * 0.4)
        context.strokeStyle = white(light * light * 0.5)
        context.stroke()
      }
      for (let edge = 0; edge < 9; edge++) {
        slab(at[0], at[1], z + (0.34 * edge) / 9, TILE, 0.22)
        context.fillStyle = edge === 0 ? '#000000' : '#1a1a1d'
        context.fill()
      }
      slab(at[0], at[1], top, TILE, 0.22)
      const [left, y] = place(at[0], at[1], top)
      const face = context.createLinearGradient(
        left - unit,
        y - unit * 0.5,
        left + unit,
        y + unit * 0.5,
      )
      face.addColorStop(0, `rgb(${62 + light * 90} ${62 + light * 90} ${68 + light * 90})`)
      face.addColorStop(1, `rgb(${24 + light * 50} ${24 + light * 50} ${27 + light * 50})`)
      context.fillStyle = face
      context.fill()
      context.strokeStyle = white(0.28 + light * 0.6)
      context.lineWidth = 1
      context.stroke()

      context.save()
      lay(at[0], at[1], top, 0.034)
      // Turned, so that it is read from the front.
      context.rotate(-Math.PI / 4)
      context.translate(-12, -12)
      context.lineWidth = 1.7
      context.lineCap = 'round'
      context.lineJoin = 'round'
      context.strokeStyle = white(0.72 + light * 0.28)
      context.stroke(pathOf(icon))
      context.restore()

      if (icon === 'box') {
        const [dotX, dotY] = place(at[0] + 0.5, at[1] - 0.5, top)
        const halo = context.createRadialGradient(dotX, dotY, 0, dotX, dotY, unit * 0.34)
        halo.addColorStop(0, green(0.35 + light * 0.4))
        halo.addColorStop(1, green(0))
        context.fillStyle = halo
        context.fillRect(dotX - unit, dotY - unit, unit * 2, unit * 2)
        context.fillStyle = green(1)
        context.beginPath()
        context.ellipse(dotX, dotY, unit * 0.06, unit * 0.042, 0, 0, Math.PI * 2)
        context.fill()
      }
    }

    // Threads up to the next layer. That one covers their upper end.
    for (const way of WAYS) {
      for (const [i, to] of way.entries()) {
        const from = way[i - 1]
        if (!from || to[2] !== z || from[2] === z) continue
        const [start, end] = [place(...from), place(to[0], to[1], z + 0.36)]
        const thread = context.createLinearGradient(...start, ...end)
        thread.addColorStop(0, white(0.05))
        thread.addColorStop(1, white(0.34))
        context.strokeStyle = thread
        context.beginPath()
        context.moveTo(...start)
        context.lineTo(...end)
        context.stroke()
      }
    }
    context.save()
    context.globalCompositeOperation = 'lighter'
    for (const run of runs) {
      for (let tail = 0; tail < 16; tail++) {
        const spot = along(run, Math.max(0, run.now - tail * 0.06))
        if (!spot || run.now - tail * 0.06 < 0) continue
        // Between two layers it belongs to the lower one, so the upper one covers it.
        const mine =
          spot[2] >= z &&
          spot[2] < z + 3.1 &&
          (index === LAYERS.length - 1 || spot[2] < LAYERS[index + 1]!.z)
        if (!mine) continue
        const [left, top] = place(spot[0], spot[1], spot[2] + 0.02)
        const strong = (1 - tail / 16) ** 2
        const spark = context.createRadialGradient(left, top, 0, left, top, unit * 0.2)
        spark.addColorStop(0, white(0.55 * strong))
        spark.addColorStop(0.3, white(0.18 * strong))
        spark.addColorStop(1, white(0))
        context.fillStyle = spark
        context.fillRect(left - unit, top - unit, unit * 2, unit * 2)
      }
    }
    context.restore()
  }
  // Away at the edges.
  const floor = context.createLinearGradient(0, height * 0.86, 0, height)
  floor.addColorStop(0, 'rgb(0 0 0 / 0)')
  floor.addColorStop(1, `rgb(0 0 0 / ${0.5 * smooth(0, 1, 1)})`)
  context.fillStyle = floor
  context.fillRect(0, height * 0.86, width, height * 0.14)
}
