import { Button, Problem } from '../../ui'
import { type Part, Section, useSave } from './parts'

/** Makes texts smaller on their way to visitors. */
export function Compression({ app, rules, mayEdit }: Part) {
  const save = useSave(app)
  const on = rules.compress
  return (
    <Section
      title="Compression"
      about={
        on
          ? 'HTML, CSS, JSON and other texts are sent compressed.'
          : 'Send HTML, CSS, JSON and other texts compressed, so pages load faster on slow lines. Leave it off if a page shows a secret next to text that somebody else wrote, because its size can help to guess the secret.'
      }
    >
      {mayEdit && (
        <Button
          look={on ? 'plain' : 'go-soft'}
          className="self-start"
          disabled={save.pending}
          onClick={() => save.send({ compress: !on })}
        >
          {on ? 'Turn off compression' : 'Turn on compression'}
        </Button>
      )}
      <Problem error={save.error} />
    </Section>
  )
}
