import { renderToStaticMarkup } from 'react-dom/server'
import { expect, test } from 'vitest'
import { Facts, Meter } from './Card'
import { Status } from './Status'
import { Table } from './Table'
import { Steps } from './Window'

const columns = [
  { title: 'Name', cell: (row: { name: string }) => row.name },
  { title: 'Used', cell: () => '3 days ago', wideOnly: true },
]
const table = (rows: { name: string }[], actions = false) =>
  renderToStaticMarkup(
    <Table
      label="API keys"
      rows={rows}
      id={(row) => row.name}
      columns={columns}
      actions={actions ? (row) => <button>Delete {row.name}</button> : undefined}
      empty="There are no keys yet."
    />,
  )

test('a table names itself, its columns and its rows', () => {
  const html = table([{ name: 'ci' }])
  expect(html).toContain('<table aria-label="API keys"')
  expect(html).toMatch(/<th scope="col"[^>]*>Used/)
  expect(html).toMatch(/<th scope="row"[^>]*>ci/)
  expect(html).not.toContain('Actions')
})

test('buttons of a row are in the page also when they do not show', () => {
  const html = table([{ name: 'ci' }], true)
  expect(html).toContain('Actions')
  expect(html).toContain('Delete ci')
})

test('an empty table says so', () => {
  const html = table([])
  expect(html).not.toContain('<table')
  expect(html).toContain('There are no keys yet.')
})

test('a status is never only a color', () => {
  const html = renderToStaticMarkup(<Status look="live">Live</Status>)
  expect(html).toContain('Live')
  expect(html).not.toContain('role=')
})

test('a bar stays inside its line, also without a number', () => {
  const width = (part: number) =>
    /scaleX\(([\d.]+)\)/.exec(
      renderToStaticMarkup(<Meter label="Disk" part={part} text="?" />),
    )?.[1]
  expect([-1, 0.25, 7, Number.NaN].map(width)).toEqual(['0', '0.25', '1', '0'])
})

test('facts and steps keep their order', () => {
  const facts = renderToStaticMarkup(
    <Facts
      facts={[
        { title: 'Status', value: 'Live' },
        { title: 'Took', value: '41 s' },
      ]}
    />,
  )
  expect(facts.indexOf('Status')).toBeLessThan(facts.indexOf('Took'))
  const steps = renderToStaticMarkup(
    <Steps
      steps={[
        { title: 'Copy it', children: null },
        { title: 'Run it', children: null },
      ]}
    />,
  )
  expect(steps).toMatch(/1.*Copy it.*2.*Run it/)
})
