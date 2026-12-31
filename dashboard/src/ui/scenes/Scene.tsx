import { useEffect, useRef } from 'react'

/** Draws one picture. `time` is in seconds, `width` and `height` in CSS pixels. */
export type Draw = (
  context: CanvasRenderingContext2D,
  size: { width: number; height: number },
  time: number,
) => void

/** With less motion, the picture is the one of this moment. */
const STILL = 6.4

/**
 * A moving picture without words, for decoration only. The browser stops it while the page is
 * hidden, and people who asked for less motion get one still picture.
 */
export function Scene({ draw, className = '' }: { draw: Draw; className?: string }) {
  const canvas = useRef<HTMLCanvasElement>(null)
  useEffect(() => {
    const element = canvas.current
    const context = element?.getContext('2d')
    if (!element || !context) return
    const calm = matchMedia('(prefers-reduced-motion: reduce)')
    const size = { width: 0, height: 0 }
    let frame = 0
    let begin: number | undefined
    const paint = (time: number) => {
      if (size.width === 0) return
      context.clearRect(0, 0, size.width, size.height)
      draw(context, size, time)
    }
    const next = (now: number) => {
      begin ??= now
      paint(STILL + (now - begin) / 1000)
      frame = requestAnimationFrame(next)
    }
    const start = () => {
      cancelAnimationFrame(frame)
      if (calm.matches) paint(STILL)
      else frame = requestAnimationFrame(next)
    }
    const watch = new ResizeObserver(() => {
      const { width, height } = element.getBoundingClientRect()
      const sharp = Math.min(devicePixelRatio, 2)
      Object.assign(size, { width, height })
      element.width = Math.round(width * sharp)
      element.height = Math.round(height * sharp)
      context.setTransform(sharp, 0, 0, sharp, 0, 0)
      start()
    })
    watch.observe(element)
    calm.addEventListener('change', start)
    return () => {
      cancelAnimationFrame(frame)
      watch.disconnect()
      calm.removeEventListener('change', start)
    }
  }, [draw])
  return <canvas ref={canvas} aria-hidden="true" className={`pointer-events-none ${className}`} />
}

export const white = (alpha: number) => `rgb(255 255 255 / ${Math.max(0, alpha)})`
export const green = (alpha: number) => `rgb(116 236 160 / ${Math.max(0, alpha)})`
export const smooth = (from: number, to: number, value: number) => {
  const part = Math.min(1, Math.max(0, (value - from) / (to - from)))
  return part * part * (3 - 2 * part)
}
