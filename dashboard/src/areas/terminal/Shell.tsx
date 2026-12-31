import '@xterm/xterm/css/xterm.css'
import { FitAddon } from '@xterm/addon-fit'
import { Terminal } from '@xterm/xterm'
import { useEffect, useEffectEvent, useRef } from 'react'
import { ApiError } from '../../api/client'
import { Button } from '../../ui'
import { applyStyles, documentForStyles } from './styles'

type Props = { serviceId: string; container: string; end: (reason?: Error) => void }

/** An open terminal. It closes with the page. */
export function Shell({ serviceId, container, end }: Props) {
  const place = useRef<HTMLDivElement>(null)
  const over = useEffectEvent(end)

  useEffect(() => {
    const element = place.current!
    const color = (name: string) => getComputedStyle(element).getPropertyValue(name).trim()
    const terminal = new Terminal({
      documentOverride: documentForStyles(),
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
      container,
      columns: String(terminal.cols),
      rows: String(terminal.rows),
    })
    const base = location.origin.replace(/^http/, 'ws')
    const address = `${base}/api/v1/services/${encodeURIComponent(serviceId)}/terminal?${query}`
    const socket = new WebSocket(address)
    socket.binaryType = 'arraybuffer'
    const send = (data: Uint8Array<ArrayBuffer> | string) => {
      if (socket.readyState === WebSocket.OPEN) socket.send(data)
    }
    const encoder = new TextEncoder()
    terminal.onData((text) => send(encoder.encode(text)))
    // Mouse positions, which are bytes and no text.
    terminal.onBinary((bytes) => send(Uint8Array.from(bytes, (byte) => byte.charCodeAt(0))))
    terminal.onResize(({ cols, rows }) => send(JSON.stringify({ columns: cols, rows })))

    let opened = false
    let reason: Error | undefined
    socket.onopen = () => {
      opened = true
      // It may have changed while it was opening.
      send(JSON.stringify({ columns: terminal.cols, rows: terminal.rows }))
      terminal.focus()
    }
    socket.onmessage = ({ data }: MessageEvent<ArrayBuffer | string>) => {
      if (typeof data === 'string') {
        reason = new ApiError('conflict', String(JSON.parse(data).error))
      } else {
        terminal.write(new Uint8Array(data))
      }
    }
    socket.onclose = () => {
      const refused = 'The terminal could not be opened. Sign in again if this stays.'
      over(reason ?? (opened ? undefined : new ApiError('unreachable', refused)))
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
  }, [serviceId, container])

  return (
    <section aria-label="Terminal" className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <p className="font-mono text-muted wrap-anywhere">{container}</p>
        <Button look="plain" onClick={() => end()}>
          Close terminal
        </Button>
      </div>
      <div className="rounded-md border border-line bg-panel p-3">
        <div ref={place} className="h-[60vh] min-h-64 overflow-hidden font-mono" />
      </div>
    </section>
  )
}
