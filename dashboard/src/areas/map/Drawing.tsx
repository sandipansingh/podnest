import { useId, useMemo } from 'react'
import type { Place } from './facts'
import { type Box, layout } from './layout'
import { domainsOf, MaybeLink } from './links'

/** The items of one environment as boxes, with lines from left to right. */
export function Drawing({ place }: { place: Place }) {
  const { boxes, lines, size, width, height } = useMemo(() => layout(place.items), [place])
  const arrow = useId()
  const away = place.items.flatMap((item) =>
    item.uses.filter((other) => other.elsewhere).map((other) => ({ item, other })),
  )
  return (
    <>
      <div className="max-h-[70vh] overflow-auto rounded-md border border-line p-6">
        <div className="relative" style={{ width, height }}>
          <svg
            aria-hidden="true"
            width={width}
            height={height}
            className="absolute inset-0 overflow-visible fill-none stroke-muted"
          >
            <marker
              id={arrow}
              viewBox="0 0 6 6"
              refX="6"
              refY="3"
              markerWidth="6"
              markerHeight="6"
              orient="auto"
            >
              <path d="M 0 0 L 6 3 L 0 6" />
            </marker>
            {lines.map((line) => (
              <path key={line.key} d={line.path} markerEnd={`url(#${arrow})`} />
            ))}
          </svg>
          <ul aria-label={`Map of ${place.name}`}>
            {boxes.map((box) => (
              <li
                key={box.key}
                className="absolute flex flex-col justify-center rounded-md border border-line-strong bg-panel px-3"
                style={{ left: box.x, top: box.y, ...size }}
              >
                <Words box={box} />
              </li>
            ))}
          </ul>
        </div>
      </div>
      {away.length > 0 && (
        <ul className="text-muted">
          {away.map(({ item, other }) => (
            <li key={`${item.id} ${other.id}`} className="break-words">
              {item.name} uses {other.name} in {other.elsewhere}.
            </li>
          ))}
        </ul>
      )}
    </>
  )
}

function Words({ box: { item, domain } }: { box: Box }) {
  if (domain) {
    return (
      <>
        <MaybeLink to={domainsOf(item)} title={domain.name} className="truncate font-medium">
          {domain.name}
        </MaybeLink>
        <span className="truncate text-muted">Domain ({domain.status})</span>
      </>
    )
  }
  return (
    <>
      <MaybeLink to={item.to} title={item.name} className="truncate font-medium">
        {item.name}
      </MaybeLink>
      <span className="flex justify-between gap-2">
        <span className="truncate text-muted">{item.what}</span>
        {item.status && (
          <span className={`truncate ${item.status.color}`} title={item.status.word}>
            {item.status.word}
          </span>
        )}
      </span>
    </>
  )
}
