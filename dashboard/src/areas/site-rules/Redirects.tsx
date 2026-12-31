import { ArrowUp, Plus, Trash2 } from 'lucide-react'
import { type FormEvent, useRef, useState } from 'react'
import { Button, Field, Problem } from '../../ui'
import { Check, focus } from '../../ui/fields'
import { type Part, Section, useSave } from './parts'

/** Leads the visitors of one path to another path or site. */
export function Redirects({ app, rules, mayEdit }: Part) {
  const save = useSave(app)
  // A number for each row, so that a row keeps the cursor when others move.
  const last = useRef(rules.redirects.length)
  const [rows, setRows] = useState(() =>
    rules.redirects.map((redirect, id) => ({ ...redirect, id })),
  )
  const change = (id: number, to: object) =>
    setRows(rows.map((row) => (row.id === id ? { ...row, ...to } : row)))
  const up = (at: number) => {
    const [row] = rows.slice(at, at + 1)
    if (row)
      setRows([...rows.slice(0, at - 1), row, ...rows.slice(at - 1).filter((r) => r !== row)])
  }
  const send = (event: FormEvent) => {
    event.preventDefault()
    save.send({
      redirects: rows.map(({ from, to, permanent }) => ({ from, to, permanent })),
    })
  }
  return (
    <Section
      title="Redirects"
      about="Lead visitors of one path to another path or site. Write /old/* for everything below a path, and /* at the end of the target too to keep the rest. The first one that fits wins."
    >
      <form onSubmit={send}>
        <fieldset disabled={!mayEdit} className="flex flex-col gap-4">
          {rows.length > 0 && (
            <ol className="flex flex-col gap-3">
              {rows.map(({ id, from, to, permanent }, at) => (
                <li
                  key={id}
                  aria-label={`Redirect ${at + 1}`}
                  className="flex flex-col gap-3 rounded-lg border border-line bg-raised p-4 shadow-card"
                >
                  <div className="grid gap-3 sm:grid-cols-2">
                    <Field
                      label="From"
                      required
                      spellCheck={false}
                      autoCapitalize="none"
                      ref={id > rules.redirects.length ? focus : undefined}
                      placeholder="/old"
                      value={from}
                      onChange={(event) => change(id, { from: event.target.value })}
                    />
                    <Field
                      label="To"
                      required
                      spellCheck={false}
                      autoCapitalize="none"
                      placeholder="/new or https://example.com"
                      value={to}
                      onChange={(event) => change(id, { to: event.target.value })}
                    />
                  </div>
                  <div className="flex items-start justify-between gap-3">
                    <Check
                      label="For good"
                      hint="Browsers remember it, so you cannot take it back for people who saw it."
                      checked={permanent ?? false}
                      onChange={(event) => change(id, { permanent: event.target.checked })}
                    />
                    {mayEdit && (
                      <div className="flex gap-2">
                        {at > 0 && (
                          <Button
                            look="plain"
                            aria-label={`Move redirect ${at + 1} up`}
                            onClick={() => up(at)}
                          >
                            <ArrowUp size={16} className="my-0.5" />
                          </Button>
                        )}
                        <Button
                          look="danger-soft"
                          aria-label={`Remove redirect ${at + 1}`}
                          onClick={() => setRows(rows.filter((row) => row.id !== id))}
                        >
                          <Trash2 size={16} className="my-0.5" />
                        </Button>
                      </div>
                    )}
                  </div>
                </li>
              ))}
            </ol>
          )}
          {rows.length === 0 && !mayEdit && <p className="text-muted">There are none.</p>}
          <Problem error={save.error} />
          {mayEdit && (
            <div className="flex gap-2">
              <Button
                look="plain"
                onClick={() => {
                  last.current += 1
                  setRows([...rows, { id: last.current, from: '', to: '', permanent: false }])
                }}
              >
                <Plus size={16} /> Add redirect
              </Button>
              {(rows.length > 0 || rules.redirects.length > 0) && (
                <Button type="submit" disabled={save.pending}>
                  Save redirects
                </Button>
              )}
            </div>
          )}
        </fieldset>
      </form>
    </Section>
  )
}
