import type { AppSettings, Service } from '../../api/schema'
import { Select } from '../../ui/fields'

/** Who can open an app. */
export type Reach = NonNullable<AppSettings['reach']>

export const reachOf = (app: Pick<Service, 'kind' | 'settings'>): Reach =>
  (app.kind === 'app' && (app.settings as Partial<AppSettings>).reach) || 'public'

const HINTS: Record<Reach, string> = {
  public: 'It gets an address, and can have domains of its own.',
  private: 'Such as an API or a queue. It has no address on the internet and no domains.',
  nobody:
    'Such as a worker or a chat bot. It opens no port. A new version goes live when it keeps running.',
}

/** What the person should know before saving. */
function warningOf(saved: Reach | undefined, reach: Reach) {
  if (!saved || saved === reach) return
  if (saved === 'public')
    return 'Its address, its domains and its open previews stop answering when you save.'
  if (reach === 'public' && saved === 'private')
    return 'Everyone on the internet can open it when you save.'
  return 'This counts from the next deploy.'
}

type Props = {
  /** Nothing for a new app. */
  saved?: Reach
  value: Reach
  choose: (reach: Reach) => void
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
        onChange={(event) => choose(event.target.value as Reach)}
        hint={HINTS[value]}
        error={error}
      >
        <option value="public">Everyone on the internet</option>
        <option value="private">Only apps in the same environment</option>
        <option value="nobody">Nobody, it works in the background</option>
      </Select>
      {warning && <output className="mt-2 block text-sm">{warning}</output>}
    </div>
  )
}

/** In place of an address, for an app without one. */
export function NoAddress({ app }: { app: Service }) {
  if (reachOf(app) === 'nobody') return <>None. It works in the background.</>
  const { port } = app.settings as Partial<AppSettings>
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
