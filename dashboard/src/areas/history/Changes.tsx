import { Fragment } from 'react'
import { Empty } from '../../ui'
import { changes, exact } from './words'

/** Text exactly as it is, with a sign for each character that nobody could see. */
export function Exact({ text }: { text: string }) {
  if (text === '') return <span className="text-muted">(empty)</span>
  return exact(text).map((piece, index) =>
    piece.hidden ? (
      // The pieces of one text never move.
      // oxlint-disable-next-line react/no-array-index-key
      <Fragment key={index}>
        <span
          title={piece.breaks ? 'Line break' : 'A character that is usually not visible'}
          className="rounded-sm bg-building-bg px-0.5 text-building"
        >
          {piece.text}
        </span>
        {piece.breaks && <br />}
      </Fragment>
    ) : (
      // Kept apart, so that no piece can turn the text around it.
      // oxlint-disable-next-line react/no-array-index-key
      <bdi key={index} className="whitespace-pre-wrap">
        {piece.text}
      </bdi>
    ),
  )
}

/** What a change does, value by value. */
export function Changes({ before, after }: { before: unknown; after: unknown }) {
  const rows = changes(before, after)
  if (rows.length === 0) return <Empty>No values are different.</Empty>
  const [hasBefore, hasAfter] = [before ?? null, after ?? null].map((side) => side !== null)
  return (
    <div className="contain-inline-size overflow-x-auto rounded-lg border border-line bg-panel">
      <table className="w-full text-left">
        <thead className="text-muted">
          <tr className="border-b border-line bg-raised">
            <th scope="col" className="h-10 px-5 font-medium">
              What
            </th>
            {hasBefore && (
              <th scope="col" className="h-10 px-5 font-medium">
                Before
              </th>
            )}
            {hasAfter && (
              <th scope="col" className="h-10 px-5 font-medium">
                After
              </th>
            )}
          </tr>
        </thead>
        <tbody className="divide-y divide-line align-top">
          {rows.map((row) => (
            <tr key={row.name}>
              <th scope="row" className="px-5 py-3 font-mono font-normal break-all">
                <Exact text={row.name || 'value'} />
              </th>
              {hasBefore && <Value text={row.before} />}
              {hasAfter && <Value text={row.after} />}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  )
}

function Value({ text }: { text: string | undefined }) {
  return (
    <td className="px-5 py-3 font-mono break-all">
      {text === undefined ? <span className="text-muted">nothing</span> : <Exact text={text} />}
    </td>
  )
}
