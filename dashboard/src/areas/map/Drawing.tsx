import { Box as BoxIcon, Database, Globe, Layers, Minus, Plus } from 'lucide-react'
import { useCallback, useId, useMemo, useState } from 'react'
import { Button } from '../../ui'
import { Status } from '../../ui/Status'
import type { Item } from './facts'
import { type Box, layout } from './layout'
import { ItemLink } from './links'

const ICONS = { app: BoxIcon, database: Database, compose: Layers, template: Layers }
const PADDING = 24
const clamp = (zoom: number) => Math.min(1.5, Math.max(0.3, zoom))

/** The items of one environment as boxes, with lines from left to right. */
export function Drawing({ name, items, open }: { name: string; items: Item[]; open?: string }) {
  const { boxes, lines, size, width, height } = useMemo(() => layout(items), [items])
  // Fits the width until somebody zooms. A tall map scrolls, or its words would become too small.
  const [chosen, setChosen] = useState<number>()
  const [room, setRoom] = useState(0)
  const measure = useCallback((element: HTMLDivElement) => {
    const watch = new ResizeObserver(() => setRoom(element.clientWidth - 2 * PADDING))
    watch.observe(element)
    return () => watch.disconnect()
  }, [])
  const zoom = chosen ?? (room > 0 ? clamp(Math.min(1, room / width)) : 1)
  const mark = useId()
  return (
    <div className="overflow-hidden rounded-md border border-line max-md:hidden">
      <div className="flex h-12 items-center justify-between border-b border-line bg-panel px-4">
        <p>
          <span className="font-medium">Map</span>{' '}
          <span className="ml-1 text-muted">
            {items.length} {items.length === 1 ? 'service' : 'services'}
          </span>
        </p>
        <div className="flex gap-1">
          <Button look="quiet" aria-label="Smaller" onClick={() => setChosen(clamp(zoom - 0.15))}>
            <Minus size={16} />
          </Button>
          <Button look="quiet" aria-label="Larger" onClick={() => setChosen(clamp(zoom + 0.15))}>
            <Plus size={16} />
          </Button>
          <Button look="quiet" onClick={() => setChosen(undefined)}>
            Fit
          </Button>
        </div>
      </div>
      <div ref={measure} className="flex max-h-[65vh] min-h-96 overflow-auto bg-dots p-6">
        <div className="m-auto" style={{ width: width * zoom, height: height * zoom }}>
          <div
            className="relative origin-top-left"
            style={{ width, height, transform: `scale(${zoom})` }}
          >
            <svg
              aria-hidden="true"
              width={width}
              height={height}
              className="absolute inset-0 overflow-visible fill-none stroke-line-strong"
            >
              <marker
                id={mark}
                viewBox="0 0 6 6"
                refX="3"
                refY="3"
                markerWidth="6"
                markerHeight="6"
              >
                <circle cx="3" cy="3" r="2" className="fill-muted stroke-none" />
              </marker>
              {lines.map((line) => (
                <path
                  key={line.key}
                  d={line.path}
                  markerStart={`url(#${mark})`}
                  markerEnd={`url(#${mark})`}
                />
              ))}
            </svg>
            <ul aria-label={`Map of ${name}`}>
              {boxes.map((box) => (
                <li
                  key={box.key}
                  className={`absolute flex items-center gap-3 rounded-md border bg-panel px-3 ${box.item.id === open && !box.domain ? 'border-text' : 'border-line-strong'} ${box.item.to ? 'hover:border-muted' : ''}`}
                  style={{ left: box.x, top: box.y, ...size }}
                >
                  <Words box={box} />
                </li>
              ))}
            </ul>
            {/* The table below says the same in words. */}
            <div aria-hidden="true">
              {lines
                .filter((line) => line.envVars.length > 0)
                .map(({ key, envVars, middle: [left, top] }) => (
                  <span
                    key={key}
                    title={envVars.join(', ')}
                    className="absolute flex max-w-32 -translate-1/2 gap-1 rounded-sm border border-line bg-page px-1.5 py-0.5 font-mono text-[11px] text-muted"
                    style={{ left, top }}
                  >
                    <span className="truncate">{envVars[0]}</span>
                    {envVars.length > 1 && <span>+{envVars.length - 1}</span>}
                  </span>
                ))}
            </div>
          </div>
        </div>
      </div>
    </div>
  )
}

function Words({ box: { item, domain } }: { box: Box }) {
  const Icon = domain ? Globe : ICONS[item.kind]
  return (
    <>
      <Icon size={18} className="shrink-0 text-muted" />
      <span className="flex min-w-0 flex-1 flex-col">
        <ItemLink item={item} className="truncate font-medium after:absolute after:inset-0">
          {domain ? domain.name : item.name}
        </ItemLink>
        {domain ? (
          <span className="truncate text-muted">Domain ({domain.status})</span>
        ) : item.status ? (
          <Status quiet look={item.status.look}>
            {item.status.word}
          </Status>
        ) : (
          <span className="truncate text-muted">{item.what}</span>
        )}
      </span>
    </>
  )
}
