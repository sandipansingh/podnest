import { useEffect, useRef } from 'react'
import { COLS, isLit, ROWS } from './dots'
import { lessMotion } from './motion'

/** How many dots the light of a new word passes in a second. */
const SPEED = 90

/** A display of dots. A new word comes with a wave of light from left to right. */
export function Display({ text, color }: { text: string; color: string }) {
  const canvas = useRef<HTMLCanvasElement>(null)
  const light = useRef(new Float32Array(COLS * ROWS))
  useEffect(() => {
    const element = canvas.current
    const paint = element?.getContext('2d')
    if (!element || !paint) return
    const calm = lessMotion()
    const begin = performance.now()
    let frame = 0

    const dot = (x: number, y: number, cell: number, size: number) => {
      paint.beginPath()
      paint.arc((x + 0.5) * cell, (y + 0.5) * cell, cell * size, 0, 7)
      paint.fill()
    }
    const draw = () => {
      const { clientWidth, clientHeight } = element
      const sharp = Math.min(devicePixelRatio, 2)
      element.width = Math.round(clientWidth * sharp)
      element.height = Math.round(clientHeight * sharp)
      paint.scale(sharp, sharp)
      const cell = clientWidth / COLS
      const passed = ((performance.now() - begin) / 1000) * SPEED
      for (let y = 0; y < ROWS; y++)
        for (let x = 0; x < COLS; x++) {
          const i = y * COLS + x
          const wave = calm ? 0 : Math.max(0, 1 - Math.abs(passed - x - y) / 5) * 0.8
          const goal = isLit(text, x, y) && (calm || passed > x + y) ? 1 : wave
          const before = light.current[i] ?? 0
          const now = calm ? goal : before + (goal - before) * 0.24
          light.current[i] = now
          paint.globalAlpha = 0.075
          paint.fillStyle = '#ffffff'
          dot(x, y, cell, 0.34)
          if (now < 0.03) continue
          paint.globalAlpha = now
          paint.fillStyle = color
          dot(x, y, cell, 0.38)
        }
      // It rests once the word stands, so an open page costs nothing here.
      if (!calm && passed < COLS + ROWS + SPEED) frame = requestAnimationFrame(draw)
    }
    draw()
    const sizes = new ResizeObserver(() => {
      cancelAnimationFrame(frame)
      draw()
    })
    sizes.observe(element)
    return () => {
      cancelAnimationFrame(frame)
      sizes.disconnect()
    }
  }, [text, color])
  return (
    <canvas
      ref={canvas}
      className="block w-full"
      style={{ aspectRatio: `${COLS} / ${ROWS}`, filter: `drop-shadow(0 0 6px ${color}55)` }}
    />
  )
}
