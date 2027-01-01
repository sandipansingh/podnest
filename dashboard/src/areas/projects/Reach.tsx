import type { AppSettings, Service } from '../../api/schema'
import { Select } from '../../ui/fields'

/** Who can open an app. */
export type Reach = NonNullable<AppSettings['reach']>

export const reachOf = (app: Pick<Service, 'kind' | 'settings'>): Reach =>
  (app.kind === 'app' && (app.settings as Partial<AppSettings>).reach) || 'public'

/** What a person chooses. An app that only has scheduled jobs is one that nobody can open. */
export type Choice = Reach | 'jobs'

export const choiceOf = ({ reach, only_jobs }: Partial<AppSettings>): Choice =>
  only_jobs ? 'jobs' : (reach ?? 'public')

const HINTS: Record<Choice, string> = {
  public: 'It gets an address, and can have domains of its own.',
  private: 'Such as an API or a queue. It has no address on the internet and no domains.',
  nobody:
    'Such as a worker or a chat bot. It opens no port. A new version goes live when it keeps running.',
  jobs: 'Such as a repository of scripts. Nothing of it runs in between. Each scheduled job gets a container of its own, and a deploy only builds the new version.',
}

/** What the person should know before saving. */
function warningOf(saved: Choice | undefined, reach: Choice) {
  if (!saved || saved === reach) return
  if (saved === 'public')
    return 'Its address, its domains and its open previews stop answering when you save.'
  if (reach === 'public' && saved === 'private')
    return 'Everyone on the internet can open it when you save.'
  return 'This counts from the next deploy.'
}

type Props = {
  /** Nothing for a new app. */
  saved?: Choice
  value: Choice
  choose: (reach: Choice) => void
  error: unknown
}

export function ReachChoice({ saved, value, choose, error }: Props) {
  const warning = warningOf(saved, value)
  return (
    <div className="@xl:col-span-2">
      <Select
        label="Who can open it"
        name="reach"
        value={value}
        onChange={(event) => choose(event.target.value as Choice)}
        hint={HINTS[value]}
        error={error}
      >
        <option value="public">Everyone on the internet</option>
        <option value="private">Only apps in the same environment</option>
        <option value="nobody">Nobody, it works in the background</option>
        <option value="jobs">Nobody, it only has scheduled jobs</option>
      </Select>
      {warning && <output className="mt-2 block text-sm">{warning}</output>}
    </div>
  )
}

/** In place of an address, for an app without one. */
export function NoAddress({ app }: { app: Service }) {
  const { port, only_jobs } = app.settings as Partial<AppSettings>
  if (only_jobs) return <>None. Only its scheduled jobs run.</>
  if (reachOf(app) === 'nobody') return <>None. It works in the background.</>
  return (
    <>
      <span className="font-medium break-all">
        http://{app.slug}
        {port ? `:${port}` : ''}
      </span>
      <span className="block text-muted">
        {port
          ? 'Only apps in the same environment reach it.'
          : 'Only apps in the same environment reach it, with its port behind the name. That is 8080 if the app does not say another.'}
      </span>
    </>
  )
}
