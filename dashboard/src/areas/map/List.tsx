import type { Item, Other } from './facts'
import { domainsOf, MaybeLink } from './links'

/** The same facts as the drawing, as text. */
export function List({ items }: { items: Item[] }) {
  return (
    <ul className="divide-y divide-line rounded-md border border-line bg-panel">
      {items.map((item) => (
        <li key={item.id} className="flex flex-col gap-1 px-4 py-3">
          <p className="flex flex-wrap gap-x-4">
            <MaybeLink to={item.to} className="font-medium break-words">
              {item.name}
            </MaybeLink>
            <span className="text-muted">{item.what}</span>
            {item.status && (
              <span className={`ml-auto ${item.status.color}`}>{item.status.word}</span>
            )}
          </p>
          <ul className="flex flex-col gap-1 empty:hidden">
            {item.domains.map((domain) => (
              <li key={domain.id} className="break-words">
                <span className="text-muted">Domain </span>
                <MaybeLink to={domainsOf(item)}>{domain.name}</MaybeLink>
                <span className="text-muted">
                  {domain.redirectTo && ` sends visitors to ${domain.redirectTo}`} ({domain.status})
                </span>
              </li>
            ))}
            {item.uses.map((other) => (
              <Connection key={`uses ${other.id}`} word="Uses" other={other} />
            ))}
            {item.usedBy.map((other) => (
              <Connection key={`by ${other.id}`} word="Used by" other={other} />
            ))}
          </ul>
        </li>
      ))}
    </ul>
  )
}

function Connection({ word, other }: { word: string; other: Other }) {
  return (
    <li className="break-words">
      <span className="text-muted">{word} </span>
      {other.name}
      <span className="text-muted">{other.elsewhere && ` in ${other.elsewhere}`} through </span>
      <code>{other.envVars.join(', ')}</code>
    </li>
  )
}
