import type { Tab } from '../projects/tabs'
import { Access } from './Access'
import { Connect } from './Connect'
import { type Database, isFile, type Place } from './data'
import { Settings } from './Settings'

/** One tab on the page of a database. It draws no `Screen`, the page around it does. */
export type DatabaseTab = Tab<{ database: Database; place: Place | undefined }> & {
  /** False for a kind that does not have this. */
  fits?: (database: Database) => boolean
}

/** Areas add theirs with `export const tab: DatabaseTab` in `src/areas/<area>/database-tab.tsx`. */
const others = Object.values(
  import.meta.glob<DatabaseTab>('../*/database-tab.tsx', { eager: true, import: 'tab' }),
)

/** The first one is what the page of a database opens with. */
const all: DatabaseTab[] = [
  ...others,
  { path: 'connect', title: 'Connect', order: 10, Component: Connect },
  {
    path: 'internet',
    title: 'Internet access',
    order: 30,
    Component: Access,
    fits: ({ database }: Database) => !isFile(database.engine),
  },
  { path: 'settings', title: 'Settings', order: 50, Component: Settings },
].toSorted((a, b) => a.order - b.order)

export const tabsOf = (database: Database) => all.filter(({ fits }) => fits?.(database) ?? true)
