import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import type { Template } from '../../api/schema'
import { Empty, Field, Load, Screen } from '../../ui'
import { Select } from '../../ui/fields'
import { useTemplates } from './data'
import { categoriesOf, find } from './words'

export default function Templates() {
  const templates = useTemplates()
  return (
    <Screen title="One-click services">
      <Load query={templates}>
        {(all) =>
          all.length === 0 ? (
            <Empty>The list is empty. Podnest fills it when its engine starts.</Empty>
          ) : (
            <Found all={all} />
          )
        }
      </Load>
    </Screen>
  )
}

function Found({ all }: { all: Template[] }) {
  const [words, setWords] = useState('')
  const [category, setCategory] = useState('')
  const found = find(all, words, category)
  return (
    <>
      <p className="text-muted">
        Ready-made programs. Each one was started and tested in the version you see.
      </p>
      <div className="flex flex-wrap gap-4">
        <Field
          label="Search"
          type="search"
          value={words}
          onChange={(event) => setWords(event.target.value)}
        />
        <Select
          label="Category"
          value={category}
          onChange={(event) => setCategory(event.target.value)}
        >
          <option value="">All</option>
          {categoriesOf(all).map((one) => (
            <option key={one}>{one}</option>
          ))}
        </Select>
      </div>
      <output className="text-muted">
        {found.length === 1 ? '1 service' : `${found.length} services`}
      </output>
      {found.length === 0 ? (
        <Empty>Nothing fits this search.</Empty>
      ) : (
        <ul className="contain-inline-size divide-y divide-line rounded-md border border-line bg-panel">
          {found.map((one) => (
            <li key={one.slug}>
              <Link
                to="/templates/$slug"
                params={{ slug: one.slug }}
                className="flex flex-col gap-1 px-4 py-3 hover:bg-selected"
              >
                <span className="flex flex-wrap gap-x-3">
                  <span className="font-medium wrap-anywhere">{one.name}</span>
                  <span className="text-muted wrap-anywhere">{one.version}</span>
                </span>
                <span className="wrap-anywhere text-muted">{one.description}</span>
              </Link>
            </li>
          ))}
        </ul>
      )}
    </>
  )
}
