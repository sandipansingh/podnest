import { Link } from '@tanstack/react-router'
import type { ReactNode } from 'react'
import type { Item } from './facts'

/** Opens the panel of an item. Only text for what has no page yet. */
export function ItemLink(props: {
  item: Item
  className?: string
  focus?: (on: boolean) => void
  children: ReactNode
}) {
  const { item, className, focus, children } = props
  if (!item.to) return <span className={className}>{children}</span>
  return (
    <Link
      to="."
      search={(now: object) => ({ ...now, open: item.id })}
      title={item.name}
      // Or the browser drags the address instead of the card.
      draggable={false}
      className={className}
      onFocus={() => focus?.(true)}
      onBlur={() => focus?.(false)}
    >
      {children}
    </Link>
  )
}
