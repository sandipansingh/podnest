import '@xterm/xterm/css/xterm.css'
import { FitAddon } from '@xterm/addon-fit'
import { Terminal } from '@xterm/xterm'
import { useEffect, useEffectEvent, useRef } from 'react'
import { ApiError } from '../../api/client'
import { Button } from '../../ui'
import { Frame } from './Frame'
import { Leave } from './Leave'
import { applyStyles } from './styles'

type Props = {
  /** Its address in the API, such as `/services/svc_1/terminal`. */
  path: string
  /** Which container, if there are several. */
  container?: string
  title: string
  end: (reason?: Error) => void
}

/** A terminal that ends in this time, without a key pressed, could not start. */
const AT_ONCE_MS = 5000

const endedAtOnce = (text: string) =>
  `The terminal closed right after it opened.${text && ` The last it said: ${text}`}`

function textOf({ buffer }: Terminal) {
  const lines = Array.from({ length: buffer.active.length }, (_, at) =>
    buffer.active.getLine(at)?.translateToString(true),
  )
  return lines.filter(Boolean).slice(-3).join(' ')
}

/** An open terminal. It closes with the page. */
export function Shell({ path, container, title, end }: Props) {
  const place = useRef<HTMLDivElement>(null)
  const typed = useRef(false)
  const over = useEffectEvent(end)

  useEffect(() => {
    const element = place.current!
    const color = (name: string) => getComputedStyle(element).getPropertyValue(name).trim()
    const terminal = new Terminal({
      cursorBlink: !matchMedia('(prefers-reduced-motion: reduce)').matches,
      fontFamily: getComputedStyle(element).fontFamily,
      fontSize: 13,
      theme: { background: color('--panel'), foreground: color('--text') },
    })
    const fit = new FitAddon()
    terminal.loadAddon(fit)
    terminal.open(element)
    const removeStyles = applyStyles(element)
    fit.fit()

    const query = new URLSearchParams({
      ...(container && { container }),
      columns: String(terminal.cols),
      rows: String(terminal.rows),
    })
    const base = location.origin.replace(/^http/, 'ws')
    const socket = new WebSocket(`${base}/api/v1${path}?${query}`)
    socket.binaryType = 'arraybuffer'
    const send = (data: Uint8Array<ArrayBuffer> | string) => {
      if (socket.readyState === WebSocket.OPEN) socket.send(data)
    }
    const encoder = new TextEncoder()
    typed.current = false
    terminal.onData((text) => {
      typed.current = true
      send(encoder.encode(text))
    })
    // Mouse positions, which are bytes and no text.
    terminal.onBinary((bytes) => send(Uint8Array.from(bytes, (byte) => byte.charCodeAt(0))))
    terminal.onResize(({ cols, rows }) => send(JSON.stringify({ columns: cols, rows })))

    let opened = 0
    let reason: Error | undefined
    socket.onopen = () => {
      opened = Date.now()
      // It may have changed while it was opening.
      send(JSON.stringify({ columns: terminal.cols, rows: terminal.rows }))
      terminal.focus()
    }
    socket.onmessage = ({ data }: MessageEvent<ArrayBuffer | string>) => {
      if (typeof data === 'string') {
        const { error, code = 'conflict' } = JSON.parse(data)
        reason = new ApiError(String(code), String(error))
      } else {
        terminal.write(new Uint8Array(data))
      }
    }
    socket.onclose = () => {
      const refused = 'The terminal could not be opened. Sign in again if this stays.'
      if (!opened) reason ??= new ApiError('unreachable', refused)
      if (reason || typed.current || Date.now() - opened > AT_ONCE_MS) return over(reason)
      // It is gone before anybody could read it. This waits until the last text is in the terminal.
      terminal.write('', () => over(new ApiError('conflict', endedAtOnce(textOf(terminal)))))
    }

    const watch = new ResizeObserver(() => fit.fit())
    watch.observe(element)
    return () => {
      watch.disconnect()
      socket.onclose = null
      socket.close()
      terminal.dispose()
      removeStyles()
    }
  }, [path, container])

  return (
    <Frame
      title={title}
      actions={
        <Button look="plain" onClick={() => end()}>
          Close terminal
        </Button>
      }
    >
      <div className="h-full p-4">
        <div ref={place} className="h-full overflow-hidden font-mono tracking-normal" />
      </div>
      <Leave typed={typed} />
    </Frame>
  )
}
