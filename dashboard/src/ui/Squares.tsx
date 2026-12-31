import { useEffect, useRef } from 'react'
import { CELL, GROWN, isMark, PER_SECOND, squares } from './squareClouds'

/** Thin squares in two corners of the page. At their edge, some come and go. */
export function Squares() {
  const canvas = useRef<HTMLCanvasElement>(null)
  useEffect(() => {
    const element = canvas.current
    const context = element?.getContext('2d')
    if (!element || !context) return
    const calm = matchMedia('(prefers-reduced-motion: reduce)')
    const color = getComputedStyle(element).color
    const begin = performance.now()
    let before = ''
    const draw = () => {
      const { innerWidth: width, innerHeight: height } = window
      const time = calm.matches ? GROWN : (performance.now() - begin) / 1000
      const shown = squares(width, height, time)
      const now = `${width} ${height} ${shown.map(({ x, y }) => y * 1000 + x).join()}`
      if (document.hidden || now === before) return
      before = now
      const sharp = devicePixelRatio
      element.width = Math.round(width * sharp)
      element.height = Math.round(height * sharp)
      context.scale(sharp, sharp)
      context.strokeStyle = color
      context.fillStyle = color
      for (const { x, y } of shown) {
        // Squares side by side share their line.
        context.strokeRect(x * CELL + 0.5, y * CELL + 0.5, CELL, CELL)
        if (isMark({ x, y })) mark(context, x * CELL, y * CELL)
      }
    }
    draw()
    const timer = setInterval(draw, 1000 / PER_SECOND)
    return () => clearInterval(timer)
  }, [])
  return (
    <canvas
      ref={canvas}
      aria-hidden="true"
      className="pointer-events-none fixed inset-0 -z-10 size-full text-line-strong/70"
    />
  )
}

/** The dock of the logo with its block, small inside a square. */
function mark(context: CanvasRenderingContext2D, x: number, y: number) {
  context.fillRect(x + 9, y + 12, 3, 12)
  context.fillRect(x + 21, y + 12, 3, 12)
  context.fillRect(x + 9, y + 21, 15, 3)
  context.fillRect(x + 13.5, y + 9, 6, 10.5)
}
