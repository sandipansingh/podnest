import { Fragment } from 'react'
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
  if (rows.length === 0) return <p className="text-muted">No values are different.</p>
  const [hasBefore, hasAfter] = [before ?? null, after ?? null].map((side) => side !== null)
  return (
    <div className="overflow-x-auto rounded-md border border-line bg-panel">
      <table className="w-full text-left">
        <thead className="text-muted">
          <tr>
            <th scope="col" className="px-4 py-2 font-normal">
              What
            </th>
            {hasBefore && (
              <th scope="col" className="px-4 py-2 font-normal">
                Before
              </th>
            )}
            {hasAfter && (
              <th scope="col" className="px-4 py-2 font-normal">
                After
              </th>
            )}
          </tr>
        </thead>
        <tbody className="divide-y divide-line align-top">
          {rows.map((row) => (
            <tr key={row.name}>
              <th scope="row" className="px-4 py-2 font-mono font-normal break-all">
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
    <td className="px-4 py-2 font-mono break-all">
      {text === undefined ? <span className="text-muted">nothing</span> : <Exact text={text} />}
    </td>
  )
}
