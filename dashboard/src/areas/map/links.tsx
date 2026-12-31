import { Link } from '@tanstack/react-router'
import type { ReactNode } from 'react'
import { appTabs } from '../projects/tabs'
import type { Item } from './facts'

const domainsTab = appTabs.some((tab) => tab.path === 'domains') ? '/domains' : ''

type To = { to: string | undefined; className?: string; title?: string; children: ReactNode }

/** A link, or only the text for what has no screen yet. */
export function MaybeLink({ to, className = '', ...props }: To) {
  if (!to) return <span className={className} {...props} />
  return <Link to={to} className={`hover:underline ${className}`} {...props} />
}

/** Where the domains of a service are changed. */
export const domainsOf = ({ to }: Item) => to && to + domainsTab
