import { Search } from 'lucide-react'
import { Fragment, type ReactNode, useSyncExternalStore } from 'react'
import { Empty } from '.'

export type Column<Row> = {
  title: string
  cell: (row: Row) => ReactNode
  /** For numbers. */
  right?: boolean
  /** Leaves it out on a phone. Never for the first one. */
  wideOnly?: boolean
}

type TableProps<Row> = {
  /** What a screen reader calls it, such as `API keys`. */
  label: string
  rows: Row[]
  id: (row: Row) => string
  /** The first one names the row. */
  columns: Column<Row>[]
  /** Buttons of a row. They show when it is pointed at or focused. On a phone they stand below it. */
  actions?: (row: Row) => ReactNode
  /** Shows them all the time, for a page that is only there for them. */
  actionsStay?: boolean
  /** Said when there are no rows. */
  empty: string
}

const phone = () => window.matchMedia('(width < 48rem)')
const onPhone = (changed: () => void) => {
  const query = phone()
  query.addEventListener('change', changed)
  return () => query.removeEventListener('change', changed)
}

/** The one table for everything: members, keys, domains, servers, services. */
export function Table<Row>({
  label,
  rows,
  id,
  columns,
  actions,
  actionsStay,
  empty,
}: TableProps<Row>) {
  const below = useSyncExternalStore(
    onPhone,
    () => phone().matches,
    () => false,
  )
  if (rows.length === 0) return <Empty>{empty}</Empty>
  const look = ({ right, wideOnly }: Column<Row>) =>
    `px-5 ${right ? 'text-right tabular-nums' : 'text-left'} ${wideOnly ? 'max-md:hidden' : ''}`
  return (
    <div className="relative contain-inline-size overflow-x-auto rounded-lg border border-line bg-panel">
      <table aria-label={label} className="w-full">
        <thead>
          <tr className="border-b border-line bg-raised text-muted">
            {columns.map((column) => (
              <th
                key={column.title}
                scope="col"
                className={`h-10 font-medium whitespace-nowrap ${look(column)}`}
              >
                {column.title}
              </th>
            ))}
            {actions && !below && (
              <th scope="col">
                <span className="sr-only">Actions</span>
              </th>
            )}
          </tr>
        </thead>
        <tbody className="divide-y divide-line">
          {rows.map((row) => (
            <Fragment key={id(row)}>
              <tr
                className={`group transition-colors hover:bg-raised ${actions && below ? 'border-b-0!' : ''}`}
              >
                {columns.map((column, at) =>
                  at === 0 ? (
                    <th
                      key={column.title}
                      scope="row"
                      className={`py-3 font-medium wrap-anywhere ${look(column)}`}
                    >
                      {column.cell(row)}
                    </th>
                  ) : (
                    <td key={column.title} className={`py-3 ${look(column)}`}>
                      {column.cell(row)}
                    </td>
                  ),
                )}
                {actions && !below && (
                  <td className="px-4 py-2">
                    <div
                      className={`flex justify-end gap-2 ${actionsStay ? '' : 'group-focus-within:opacity-100 group-hover:opacity-100 pointer-fine:opacity-0'}`}
                    >
                      {actions(row)}
                    </div>
                  </td>
                )}
              </tr>
              {actions && below && (
                <tr>
                  <td colSpan={columns.length}>
                    <div className="flex flex-wrap gap-2 px-5 pb-3 empty:hidden">
                      {actions(row)}
                    </div>
                  </td>
                </tr>
              )}
            </Fragment>
          ))}
        </tbody>
      </table>
    </div>
  )
}

/** The row above a table, a list or a log: search on the left, filters and choices after it. */
export function Tools(props: {
  /** What is searched, such as `Find a key`. */
  label: string
  text: string
  find: (text: string) => void
  children?: ReactNode
}) {
  return (
    <div className="flex flex-wrap items-center gap-2">
      <div className="relative min-w-48 flex-1 md:max-w-xs">
        <Search size={16} className="pointer-events-none absolute top-3 left-3 text-muted" />
        <input
          type="search"
          aria-label={props.label}
          placeholder={props.label}
          value={props.text}
          onChange={(event) => props.find(event.target.value)}
          className="h-10 w-full rounded-md border border-line bg-panel pr-3 pl-9 placeholder:text-muted"
        />
      </div>
      {props.children}
    </div>
  )
}

/** Rows that are not a table, such as backup copies or deploys. */
export function List({ label, children }: { label?: string; children: ReactNode }) {
  return (
    <ul
      aria-label={label}
      className="contain-inline-size divide-y divide-line rounded-md border border-line bg-panel"
    >
      {children}
    </ul>
  )
}

export function Row(props: {
  /** The first line. */
  title: ReactNode
  /** The grey line below it. */
  about?: ReactNode
  /** A status or buttons, at the end. */
  children?: ReactNode
}) {
  return (
    <li className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2 px-4 py-3">
      <div className="min-w-0">
        <div className="font-medium wrap-anywhere">{props.title}</div>
        {props.about && <div className="text-muted wrap-anywhere">{props.about}</div>}
      </div>
      {props.children && <div className="flex flex-wrap items-center gap-2">{props.children}</div>}
    </li>
  )
}
