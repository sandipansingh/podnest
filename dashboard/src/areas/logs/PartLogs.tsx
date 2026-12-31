import { useNavigate, useSearch } from '@tanstack/react-router'
import type { ComposeService, Service } from '../../api/schema'
import { Empty } from '../../ui'
import { Select } from '../../ui/fields'
import { LiveLog } from './LiveLog'

type Props = {
  service: Service
  parts: ComposeService[]
  /** The address of this tab. */
  to: string
}

/** The live log of one container of a Compose project or a one-click service. */
export function PartLogs({ service, parts, to }: Props) {
  const { service: asked } = useSearch({ strict: false }) as { service?: unknown }
  const navigate = useNavigate()
  if (parts.length === 0) return <Empty>There is no log before the first deploy.</Empty>
  // The website is what people look for first.
  const usual = parts.find(({ url }) => url) ?? parts[0]!
  const chosen = parts.find(({ name }) => name === asked) ?? usual
  return (
    <div className="flex flex-col gap-4">
      {parts.length > 1 && (
        <div className="self-start">
          <Select
            label="Service"
            value={chosen.name}
            onChange={(event) =>
              navigate({ to, search: { service: event.target.value } as never, replace: true })
            }
          >
            {parts.map(({ name }) => (
              <option key={name} value={name}>
                {name}
              </option>
            ))}
          </Select>
        </div>
      )}
      <LiveLog
        // Another container starts with an empty log.
        key={chosen.name}
        of={{ service: service.id, part: chosen.name }}
        name={`${service.slug}-${chosen.name}`}
      />
    </div>
  )
}
