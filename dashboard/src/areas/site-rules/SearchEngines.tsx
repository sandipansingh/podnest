import { Button, Problem } from '../../ui'
import { nounOf } from '../projects/noun'
import { type Part, Section, useSave } from './parts'

/** Whether a search can find the free address. Own domains are never kept out. */
export function SearchEngines({ app, rules, mayEdit }: Part) {
  const save = useSave(app)
  const on = rules.searchable
  return (
    <Section
      title="Search engines"
      about={
        on
          ? 'Search engines may list the free address from Podnest.'
          : `Search engines are asked not to list the free address from Podnest. Allow it if this ${nounOf(app)} has no domain of its own. Your own domains are never kept out.`
      }
    >
      {mayEdit && (
        <Button
          look={on ? 'plain' : 'go-soft'}
          className="self-start"
          disabled={save.pending}
          onClick={() => save.send({ searchable: !on })}
        >
          {on ? 'Keep the free address out' : 'Let search engines list it'}
        </Button>
      )}
      <Problem error={save.error} />
    </Section>
  )
}
