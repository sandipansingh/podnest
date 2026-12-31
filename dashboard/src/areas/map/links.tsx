import { Link } from '@tanstack/react-router'
import type { ReactNode } from 'react'
import type { Item } from './facts'

/** Opens the panel of an item. Only text for what has no page yet. */
export function ItemLink(props: { item: Item; className?: string; children: ReactNode }) {
  const { item, className, children } = props
  if (!item.to) return <span className={className}>{children}</span>
  return (
    <Link
      to="."
      search={(now: object) => ({ ...now, open: item.id })}
      title={item.name}
      className={className}
    >
      {children}
    </Link>
  )
}
