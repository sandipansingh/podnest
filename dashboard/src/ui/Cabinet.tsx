import { type CSSProperties, useEffect, useRef, useState } from 'react'
import './cabinet.css'
import { Display } from './Display'
import { lessMotion } from './motion'
import type { Mood, Reaction } from './reaction'

type Pod = {
  name: string
  color: string
  /** In percent of its place. */
  width: number
  height: number
}
type Cell = {
  kind: 'pod' | 'free' | 'fan' | 'vent' | 'bars' | 'display'
  pod?: Pod
  /** How many places it takes, of the four in a row. */
  wide?: 2 | 4
  tall?: boolean
  /** Phones have room for a few only. */
  phone?: boolean
}

const CORAL = '#ff7a66'
const GREEN = '#4cc38a'
const AMBER = '#f2b84b'
const BLUE = '#6ea8fe'

const place = (name: string, color: string, width: number, height: number): Cell => ({
  kind: 'pod',
  pod: { name, color, width, height },
})
const CELLS: Cell[] = [
  { kind: 'vent', wide: 2 },
  place('mail', AMBER, 58, 62),
  { kind: 'fan' },
  place('website', CORAL, 50, 66),
  { kind: 'fan' },
  { kind: 'bars', wide: 2 },
  { kind: 'display', wide: 4, phone: true },
  { ...place('shop', GREEN, 62, 60), wide: 2, phone: true },
  { ...place('api', '#ececec', 50, 74), tall: true, phone: true },
  { kind: 'free', phone: true },
  { kind: 'fan' },
  place('blog', AMBER, 62, 46),
  place('worker', BLUE, 46, 70),
  { kind: 'bars', wide: 2 },
  place('docs', CORAL, 60, 54),
  { kind: 'vent' },
  place('jobs', GREEN, 48, 64),
  { kind: 'vent', wide: 2 },
  { kind: 'fan' },
]
const places = { 1: '', 2: 'col-span-2', 4: 'col-span-4' }
const tones = { plain: '#f2f2f2', live: '#4ade80', failed: '#ff7b72' }
const GUESTS = ['#b79cf5', BLUE, '#ff9e64'] as const

/** The free place: a new pod moves in and out, like deploys do. With a name, it waits for that one. */
function useGuest(guest: string | undefined) {
  const [beat, setBeat] = useState(() => (lessMotion() ? 3 : 0))
  useEffect(() => {
    if (lessMotion()) return
    const timer = setInterval(() => setBeat((before) => before + 1), 1_500)
    return () => clearInterval(timer)
  }, [])
  const step = beat % 8
  const inside = guest === undefined ? step >= 1 && step < 7 : guest !== ''
  return {
    inside,
    ready: inside && (guest !== undefined || step >= 3),
    color: GUESTS[Math.floor(beat / 8) % GUESTS.length] ?? BLUE,
    name: inside ? guest || 'new app' : 'free',
  }
}

type Props = Reaction & {
  /** The first name of who makes an account. It becomes the name of a new pod. */
  guest?: string
}

/** A server as a cabinet. Pods live in it, look where the person looks, and hide from a password. */
export function Cabinet({ mood, text, tone, guest }: Props) {
  const root = useRef<HTMLDivElement>(null)
  useLife(root, mood)
  const free = useGuest(guest)
  return (
    <div ref={root} aria-hidden="true" data-mood={mood} data-text={text} className="cabinet">
      <div className="grid grid-cols-4 gap-(--gap)">
        {CELLS.map((cell, i) => {
          const { kind, wide = 1, tall } = cell
          const lives = kind === 'pod' || kind === 'free'
          const glow =
            cell.pod?.color ?? (kind === 'free' && free.inside ? free.color : 'transparent')
          const led = kind === 'pod' || free.ready ? '#4ade80' : free.inside ? '#ffb347' : '#3a3a3a'
          return (
            <div
              key={i}
              data-place
              className={`cabinet-bay ${kind === 'display' ? 'cabinet-screen aspect-[62/12]' : ''} ${places[wide]} ${tall ? 'row-span-2 max-lg:row-span-1' : ''} ${cell.phone ? '' : 'cabinet-big'}`}
              style={
                {
                  '--glow': glow,
                  // The lights go on from the display outwards.
                  animationDelay: `${Math.abs(Math.floor(i / 3) - 2) * 70 + (i % 4) * 45}ms`,
                } as CSSProperties
              }
            >
              <div className="cabinet-well">
                {lives && <span className="cabinet-bounce" />}
                {kind === 'fan' && <Fan />}
                {kind === 'vent' && <span className="cabinet-vent absolute inset-[16%]" />}
                {kind === 'bars' && <Bars />}
                {kind === 'display' && (
                  <span className="absolute inset-x-[2.2%] top-1/2 -translate-y-1/2">
                    <Display text={text} color={tones[tone]} />
                  </span>
                )}
                {cell.pod && <Body pod={cell.pod} order={i} wide={wide > 1} />}
                {kind === 'free' && (
                  <div
                    className={`absolute inset-0 ${free.inside ? 'cabinet-in' : 'cabinet-away'}`}
                  >
                    <Body pod={{ name: '', color: free.color, width: 56, height: 58 }} order={i} />
                  </div>
                )}
                {lives && (
                  <span
                    className={`cabinet-shutter ${mood === 'hide' ? 'down' : ''}`}
                    style={{ transitionDelay: `${(i % 4) * 45}ms` }}
                  />
                )}
              </div>
              {lives && (
                <span className="cabinet-tag">
                  <i style={{ background: led, boxShadow: `0 0 7px ${led}99` }} />
                  <span className="truncate">{cell.pod?.name ?? free.name}</span>
                </span>
              )}
            </div>
          )
        })}
      </div>
    </div>
  )
}

function Body({ pod, order, wide }: { pod: Pod; order: number; wide?: boolean }) {
  const size = {
    width: `${pod.width}%`,
    height: `${pod.height}%`,
    '--c': pod.color,
    '--e': wide ? '5%' : '9.5%',
  }
  return (
    <div
      data-pod={order}
      className="cabinet-pod absolute bottom-0 left-1/2"
      style={size as CSSProperties}
    >
      <div data-body className="cabinet-body size-full origin-bottom">
        <div
          data-eyes
          className="absolute inset-x-0 flex justify-center"
          style={{ gap: wide ? '9%' : '14%', top: pod.height > 72 ? '13%' : '24%' }}
        >
          <i className="cabinet-eye" />
          <i className="cabinet-eye" />
        </div>
      </div>
    </div>
  )
}

/** Moves the pods: their eyes, a breath, a hop under the pointer, and what they do about an answer. */
function useLife(root: React.RefObject<HTMLDivElement | null>, mood: Mood) {
  const feeling = useRef({ mood, since: 0 })
  useEffect(() => {
    feeling.current = { mood, since: performance.now() }
  }, [mood])
  useEffect(() => {
    const element = root.current
    if (!element) return
    const calm = lessMotion()
    const target = { x: innerWidth * 0.2, y: innerHeight * 0.45 }
    const pods = [...element.querySelectorAll<HTMLElement>('[data-pod]')].flatMap((pod) => {
      const body = pod.querySelector<HTMLElement>('[data-body]')
      const eyes = pod.querySelector<HTMLElement>('[data-eyes]')
      const order = Number(pod.dataset.pod)
      if (!body || !eyes) return []
      return [{ pod, body, eyes, order, x: 0, y: 0, blink: 0, hop: -1_000 }]
    })
    const begin = performance.now()
    let frame = 0

    const draw = () => {
      const now = performance.now()
      const time = now / 1000
      const { mood: feels, since } = feeling.current
      const age = (now - since) / 1000
      // Read every place first and move after that, so that the browser measures only once.
      const boxes = pods.map(({ pod }) => pod.parentElement?.getBoundingClientRect())
      pods.forEach((one, i) => {
        const box = boxes[i]
        // Without a size, it does not show on this screen.
        if (!box?.width) return
        const { order, body, eyes } = one
        const [dx, dy] = [target.x - box.left - box.width / 2, target.y - box.top - box.height / 2]
        const far = Math.hypot(dx, dy) || 1
        const reach = Math.min(1, far / 160) / far
        const no = feels === 'no' && !calm
        const goal = no
          ? { x: Math.sin(age * 15) * Math.max(0, 1 - age / 1.1) * 1.5, y: 0.2 }
          : { x: dx * reach, y: dy * reach }
        const speed = calm ? 0 : no ? 0.5 : 0.1
        one.x += (goal.x - one.x) * speed
        one.y += (goal.y - one.y) * speed
        if (time > one.blink + 0.14) one.blink = time + 1.8 + ((order * 3.7 + time * 1.3) % 4)
        const hop = Math.max(0, 1 - (now - one.hop) / 480)
        const joy =
          feels === 'glad' && !calm
            ? Math.abs(Math.sin(age * 6.5 + order * 0.8)) * 24 * Math.max(0, 1 - age / 2.6)
            : 0
        const up = Math.sin(hop * Math.PI) * 15 + joy
        const breath = calm ? 0 : Math.sin(time * 1.5 + order * 1.3) * 0.014
        body.style.transform = `translateY(${-up}px) skewX(${-one.x * 4}deg) scale(${1 - breath - up * 0.0015}, ${1 + breath + up * 0.003})`
        const width = (box.width * parseFloat(one.pod.style.width)) / 100
        eyes.style.transform = `translate(${one.x * width * 0.13}px, ${one.y * width * 0.09}px)`
        const asleep = !calm && now - begin < 1_150 + order * 45
        const open = asleep ? 0.12 : feels === 'glad' ? 0.45 : !calm && time > one.blink ? 0.1 : 1
        for (const eye of eyes.children) (eye as HTMLElement).style.transform = `scaleY(${open})`
      })
      if (!calm) frame = requestAnimationFrame(draw)
    }

    const point = (event: PointerEvent) => {
      target.x = event.clientX
      target.y = event.clientY
      const { left, top } = element.getBoundingClientRect()
      element.style.setProperty('--x', `${event.clientX - left}px`)
      element.style.setProperty('--y', `${event.clientY - top}px`)
    }
    // Where the next letter comes, about. For a password or a code, that would tell how long it is.
    const type = ({ target: field }: Event) => {
      if (!(field instanceof HTMLInputElement)) return
      const { left, top, width } = field.getBoundingClientRect()
      const letters = ['password', 'code'].includes(field.name) ? 0 : field.value.length
      target.x = left + 14 + Math.min(letters * 7.5, width - 30)
      target.y = top + 20
    }
    const touch = ({ target: over }: PointerEvent) => {
      if (calm || !(over instanceof Element)) return
      const found = over.closest('[data-place]')?.querySelector('[data-pod]')
      const one = pods.find(({ pod }) => pod === found)
      if (one && performance.now() - one.hop > 700) one.hop = performance.now()
    }

    draw()
    window.addEventListener('pointermove', point)
    document.addEventListener('input', type)
    document.addEventListener('focusin', type)
    element.addEventListener('pointerover', touch)
    return () => {
      cancelAnimationFrame(frame)
      window.removeEventListener('pointermove', point)
      document.removeEventListener('input', type)
      document.removeEventListener('focusin', type)
      element.removeEventListener('pointerover', touch)
    }
  }, [root])
}

const BLADES = [0, 1, 2, 3, 4, 5, 6]

function Fan() {
  return (
    <svg viewBox="0 0 100 100" className="absolute inset-[13%]">
      <circle cx="50" cy="50" r="47" fill="#0b0b0b" stroke="#2c2c2c" />
      <g className="cabinet-fan" fill="#242424" stroke="#3a3a3a" strokeWidth="0.8">
        {BLADES.map((blade) => (
          <path
            key={blade}
            transform={`rotate(${(blade * 360) / BLADES.length} 50 50)`}
            d="M50 50C38 42 30 22 40 6c10-3 21-1 28 4-14 8-19 24-18 40Z"
          />
        ))}
      </g>
      <circle cx="50" cy="50" r="11" fill="#1d1d1d" stroke="#3a3a3a" />
      <g fill="none" stroke="#3a3a3a">
        <circle cx="50" cy="50" r="24" />
        <circle cx="50" cy="50" r="36" />
        <path d="M50 3v94M3 50h94" />
      </g>
    </svg>
  )
}

const BARS = Array.from({ length: 30 }, (_, i) => i)
const barHeight = (i: number, time: number) =>
  0.14 + 0.8 * Math.abs(Math.sin(i * 0.41 + time * 0.8) * Math.sin(i * 0.17 - time * 0.5))

function Bars() {
  const [time, setTime] = useState(2)
  useEffect(() => {
    if (lessMotion()) return
    const timer = setInterval(() => setTime((before) => before + 0.2), 200)
    return () => clearInterval(timer)
  }, [])
  return (
    <div className="absolute inset-x-[9%] inset-y-[24%] flex items-end justify-between">
      {BARS.map((i) => (
        <span
          key={i}
          className="h-full w-[2.1%] origin-bottom rounded-full bg-[#5a5a5a] transition-transform duration-200 ease-linear"
          style={{ transform: `scaleY(${barHeight(i, time)})` }}
        />
      ))}
    </div>
  )
}
