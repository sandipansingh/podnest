import { Button, Problem } from '../../ui'
import { Check, TextArea } from '../../ui/fields'
import { nounOf } from '../projects/noun'
import { type Part, read, Section, useSave } from './parts'
import { linesOf } from './rules'

/** Keeps out programs by their name, and closes paths. */
export function Bots({ app, rules, mayEdit }: Part) {
  const save = useSave(app)
  const { bots } = rules
  return (
    <Section
      title="Bots"
      about={`A simple filter in front of this ${nounOf(app)}. It is no full firewall: a bot that lies about its name gets through.`}
    >
      <form
        onSubmit={(event) => {
          const value = read(event)
          save.send({
            bots: {
              ai: value('ai') === 'on',
              probes: value('probes') === 'on',
              names: linesOf(value('names')),
              paths: linesOf(value('paths')),
            },
          })
        }}
      >
        <fieldset disabled={!mayEdit} className="flex flex-col gap-4">
          <Check
            label="Block bots that collect pages for AI"
            name="ai"
            hint="Such as GPTBot, ClaudeBot and CCBot. AI search and assistants that a person sends still get in."
            defaultChecked={bots.ai}
          />
          <Check
            label="Block known break-in tries"
            name="probes"
            hint="Such as /.env and /.git, which no visitor asks for."
            defaultChecked={bots.probes}
          />
          <TextArea
            label="Other bots to block"
            name="names"
            placeholder="AhrefsBot"
            hint="One name per line, or a part of it, as the bot gives it."
            defaultValue={bots.names?.join('\n')}
          />
          <TextArea
            label="Closed paths"
            name="paths"
            placeholder="/xmlrpc.php"
            hint="One per line, with all below it. Nobody gets there, not even people. The addresses of single deploys still show them."
            defaultValue={bots.paths?.join('\n')}
          />
          <Problem error={save.error} />
          {mayEdit && (
            <Button type="submit" disabled={save.pending} className="self-start">
              Save bots
            </Button>
          )}
        </fieldset>
      </form>
    </Section>
  )
}
