import '@xterm/xterm/css/xterm.css'
import { FitAddon } from '@xterm/addon-fit'
import { Terminal } from '@xterm/xterm'
import { useEffect, useEffectEvent, useRef, useState } from 'react'
import { ApiError } from '../../api/client'
import { Button } from '../../ui'
import { copyKey } from './copy'
import { Frame } from './Frame'
import { KEPT_FOR_MS } from './kept'
import { Leave } from './Leave'
import { applyStyles } from './styles'

type Props = {
  /** Its address in the API, such as `/services/svc_1/terminal`. */
  path: string
  /** Which container, if there are several. */
  container?: string
  title: string
  /** If the server keeps it for a moment without its page: under which name. */
  name?: string
  /** It is open already, and only this page is new. */
  again?: boolean
  /** Something was typed, so from now on there is something to come back to. */
  onTyped?: () => void
  end: (reason?: Error) => void
}

/** A terminal that ends in this time, without a key pressed, could not start. */
const AT_ONCE_MS = 5000

/** The page closes with this code to end a terminal that the server would keep. */
const END = 4000
const TRY_EVERY_MS = 2000
/** The server says goodbye in one of these ways. Everything else is a lost connection. */
const isLost = (code: number) => code !== 1000 && code !== 1005

const endedAtOnce = (text: string) =>
  `The terminal closed right after it opened.${text && ` The last it said: ${text}`}`

function textOf({ buffer }: Terminal) {
  const lines = Array.from({ length: buffer.active.length }, (_, at) =>
    buffer.active.getLine(at)?.translateToString(true),
  )
  return lines.filter(Boolean).slice(-3).join(' ')
}

/** An open terminal. It closes with the page, or the server keeps it for a moment. */
export function Shell({ path, container, title, name, again = false, onTyped, end }: Props) {
  const place = useRef<HTMLDivElement>(null)
  const typed = useRef(false)
  const [lost, setLost] = useState(false)
  const over = useEffectEvent(end)
  const saved = useEffectEvent(() => onTyped?.())

  useEffect(() => {
    const element = place.current!
    const color = (from: string) => getComputedStyle(element).getPropertyValue(from).trim()
    const terminal = new Terminal({
      cursorBlink: !matchMedia('(prefers-reduced-motion: reduce)').matches,
      fontFamily: getComputedStyle(element).fontFamily,
      fontSize: 13,
      theme: { background: color('--panel'), foreground: color('--text') },
      // Some programs write black or dark blue, which nobody can read on a dark page.
      minimumContrastRatio: 4.5,
    })
    terminal.attachCustomKeyEventHandler((event) => copyKey(event, terminal))
    const fit = new FitAddon()
    terminal.loadAddon(fit)
    const removeStyles = applyStyles(element, () => terminal.open(element))
    fit.fit()

    let socket: WebSocket | undefined
    let timer = 0
    let opened = 0
    /** Since when there is no connection. */
    let lostAt = again ? Date.now() : 0
    /** Old text can ask the terminal something, whose answer would land in the shell. */
    let muted = false
    typed.current = again
    const send = (data: Uint8Array<ArrayBuffer> | string) => {
      if (socket?.readyState === WebSocket.OPEN) socket.send(data)
    }
    const input = (data: Uint8Array<ArrayBuffer>) => {
      if (muted || socket?.readyState !== WebSocket.OPEN) return
      if (!typed.current) {
        typed.current = true
        saved()
      }
      send(data)
    }
    const encoder = new TextEncoder()
    terminal.onData((text) => input(encoder.encode(text)))
    // Mouse positions, which are bytes and no text.
    terminal.onBinary((bytes) => input(Uint8Array.from(bytes, (byte) => byte.charCodeAt(0))))
    terminal.onResize(({ cols, rows }) => send(JSON.stringify({ columns: cols, rows })))

    const connect = (join: boolean) => {
      const query = new URLSearchParams({
        ...(container && { container }),
        columns: String(terminal.cols),
        rows: String(terminal.rows),
        ...(name && { keep: name }),
        ...(join && { join: 'true' }),
      })
      const base = location.origin.replace(/^http/, 'ws')
      const here = new WebSocket(`${base}/api/v1${path}?${query}`)
      here.binaryType = 'arraybuffer'
      socket = here
      let isHistory = false
      let isOpen = false
      let reason: Error | undefined
      here.onopen = () => {
        isOpen = true
        opened ||= Date.now()
        // It may have changed while it was opening.
        send(JSON.stringify({ columns: terminal.cols, rows: terminal.rows }))
        terminal.focus()
      }
      here.onmessage = ({ data }: MessageEvent<ArrayBuffer | string>) => {
        if (typeof data !== 'string') {
          const wasHistory = isHistory
          isHistory = false
          terminal.write(new Uint8Array(data), () => {
            if (wasHistory) muted = false
          })
          return
        }
        const { history, error, code = 'conflict' } = JSON.parse(data)
        if (!history) {
          reason = new ApiError(String(code), String(error))
          return
        }
        lostAt = 0
        setLost(false)
        isHistory = muted = true
        terminal.reset()
      }
      here.onclose = ({ code }) => {
        muted = false
        if (name && typed.current && !reason && isLost(code)) {
          lostAt ||= Date.now()
          if (Date.now() - lostAt < KEPT_FOR_MS) {
            setLost(true)
            timer = window.setTimeout(connect, TRY_EVERY_MS, true)
            return
          }
        }
        const refused = 'The terminal could not be opened. Sign in again if this stays.'
        if (!isOpen) reason ??= new ApiError('unreachable', refused)
        if (reason || typed.current || Date.now() - opened > AT_ONCE_MS) return over(reason)
        // It is gone before anybody could read it. This waits until the last text is in the terminal.
        terminal.write('', () => over(new ApiError('conflict', endedAtOnce(textOf(terminal)))))
      }
    }
    const leave = (code?: number) => {
      clearTimeout(timer)
      if (!socket) return
      socket.onclose = socket.onmessage = null
      socket.close(code)
    }
    // Not at once, because React starts everything twice while Podnest is developed.
    timer = window.setTimeout(connect, 0, again)
    // The old connection is dead by now, but the browser may notice that only much later.
    const online = () => {
      if (!name || !typed.current) return
      leave()
      connect(true)
    }
    window.addEventListener('online', online)

    const watch = new ResizeObserver(() => fit.fit())
    watch.observe(element)
    return () => {
      watch.disconnect()
      window.removeEventListener('online', online)
      leave(name && typed.current ? undefined : END)
      terminal.dispose()
      removeStyles()
    }
  }, [path, container, name, again])

  return (
    <Frame
      title={title}
      actions={
        <>
          <output className={`text-muted ${lost ? '' : 'max-md:hidden'}`}>
            {lost
              ? 'Connection lost. Trying again.'
              : name && 'Stays open for 2 minutes when you leave this page'}
          </output>
          <Button
            look="plain"
            onClick={() => {
              typed.current = false
              end()
            }}
          >
            Close terminal
          </Button>
        </>
      }
    >
      <div className="h-full p-4">
        <div ref={place} className="h-full overflow-hidden font-mono tracking-normal" />
      </div>
      <Leave typed={typed} kept={Boolean(name)} />
    </Frame>
  )
}
