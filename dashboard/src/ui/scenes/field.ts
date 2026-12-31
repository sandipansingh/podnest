import { type Draw, green, smooth, white } from './Scene'

const ACROSS = 132
const DEEP = 74
const NEAR = 3
const GAP = 0.25
/** How far the eye is above the field. */
const ABOVE = 2
/** Seconds from one signal to the next, and how long each one is seen. */
const EVERY = 1.7
const LASTS = 6

/** The same number for the same input, so that nothing has to be kept between two pictures. */
const chance = (seed: number) => {
  const value = Math.sin(seed * 127.1 + 11.7) * 43758.5453
  return value - Math.floor(value)
}

/** A wide field of points under a low horizon. Signals go up from it, and waves run out from them. */
export const field: Draw = (context, { width, height }, time) => {
  const horizon = height * 0.36
  const lens = Math.max(width * 0.62, 620)
  const middle = width / 2
  const seen = (x: number, y: number, z: number) =>
    [middle + (x / z) * lens, horizon + (y / z) * lens] as const

  // The light behind the horizon.
  const glow = context.createRadialGradient(0, 0, 0, 0, 0, width * 0.55)
  glow.addColorStop(0, white(0.22))
  glow.addColorStop(0.35, white(0.07))
  glow.addColorStop(1, white(0))
  context.save()
  context.translate(middle, horizon)
  context.scale(1, 0.34)
  context.fillStyle = glow
  context.fillRect(-width, -height * 2, width * 2, height * 4)
  context.restore()

  const signals = []
  for (let n = Math.floor(time / EVERY); n > (time - LASTS) / EVERY; n--) {
    const age = time - n * EVERY
    // Beside the form, one time left and one time right.
    const z = 6 + chance(n) * 7
    const side = n % 2 === 0 ? -1 : 1
    signals.push({ age, z, x: side * (0.4 + chance(n + 0.5) * 0.36) * z })
  }

  const drift = (time * 0.22) % GAP
  for (let row = DEEP; row >= 0; row--) {
    const z = NEAR + row * GAP - drift
    if (z < NEAR * 0.9) continue
    const far = smooth(NEAR + DEEP * GAP, 9, z)
    const close = smooth(NEAR * 0.9, 4.4, z)
    for (let column = 0; column <= ACROSS; column++) {
      const x = (column - ACROSS / 2) * GAP
      let y = ABOVE
      y -= Math.sin(x * 0.55 + time * 0.45) * 0.17 + Math.sin(z * 0.8 - x * 0.3 + time * 0.6) * 0.15
      let light = 0
      for (const signal of signals) {
        const away = Math.hypot(x - signal.x, z - signal.z)
        const ring = away - signal.age * 1.25
        if (ring > 0.9 || ring < -1.4) continue
        const wave = Math.exp(-ring * ring * 5) * Math.exp(-signal.age * 0.55)
        light += wave
        y -= wave * 0.3
      }
      const [left, top] = seen(x, y, z)
      if (left < -4 || left > width + 4 || top > height + 4) continue
      const alpha = (0.12 + 0.34 * far * (1 + (ABOVE - y) * 1.6) + light * 0.9) * far * close
      if (alpha < 0.012) continue
      const dot = Math.min(2.4, 0.7 + 5 / z) * (1 + Math.min(light, 1) * 0.55)
      context.fillStyle = white(Math.min(alpha, 0.95))
      context.fillRect(left - dot / 2, top - dot / 2, dot, dot)
    }
  }

  context.save()
  context.globalCompositeOperation = 'lighter'
  for (const { age, x, z } of signals) {
    const [left, foot] = seen(x, ABOVE - 0.1, z)
    const scale = lens / z
    const rise = smooth(0, 1.3, age)
    const fade = 1 - smooth(1.6, 4.4, age)
    const top = foot - rise * scale * 2.6
    const line = context.createLinearGradient(0, foot, 0, top)
    line.addColorStop(0, white(0.95 * fade))
    line.addColorStop(0.5, white(0.35 * fade))
    line.addColorStop(1, white(0))
    context.fillStyle = line
    context.fillRect(left - 0.6, top, 1.2, foot - top)
    // Soft light around it, wide at the foot.
    context.translate(left, foot)
    context.scale(1, 5.5)
    const halo = context.createRadialGradient(0, 0, 0, 0, 0, scale * 0.3)
    halo.addColorStop(0, white(0.16 * fade * rise))
    halo.addColorStop(0.5, white(0.03 * fade * rise))
    halo.addColorStop(1, white(0))
    context.fillStyle = halo
    context.fillRect(-scale, -scale, scale * 2, scale)
    context.scale(1, 1 / 5.5)
    context.translate(-left, -foot)
    // The spark that runs up in front.
    const run = foot - smooth(0, 1.5, age) * scale * 2.6
    context.fillStyle = white((1 - smooth(0.9, 1.5, age)) * 0.9)
    context.fillRect(left - 0.8, run, 1.6, 10)

    context.translate(left, foot)
    context.scale(1, 0.32)
    const pool = context.createRadialGradient(0, 0, 0, 0, 0, scale * 0.42)
    pool.addColorStop(0, green(0.5 * fade))
    pool.addColorStop(0.25, green(0.12 * fade))
    pool.addColorStop(1, green(0))
    context.fillStyle = pool
    context.beginPath()
    context.arc(0, 0, scale * 0.42, 0, Math.PI * 2)
    context.fill()
    context.scale(1, 1 / 0.32)
    context.translate(-left, -foot)
  }
  context.restore()

  // Dark at the edges, so that the eye stays in the middle.
  const edge = context.createRadialGradient(
    middle,
    height / 2,
    height * 0.35,
    middle,
    height / 2,
    width * 0.62,
  )
  edge.addColorStop(0, 'rgb(0 0 0 / 0)')
  edge.addColorStop(1, 'rgb(0 0 0 / 0.7)')
  context.fillStyle = edge
  context.fillRect(0, 0, width, height)
}
