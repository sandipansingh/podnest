import { Cpu, Download, MemoryStick, Upload } from 'lucide-react'
import { useState } from 'react'
import type { Service, UsageHistory } from '../../api/schema'
import { Load } from '../../ui'
import { Box } from '../servers/parts'
import { Chart, Span } from './Chart'
import { useServiceHistory } from './data'
import { Measuring, PickTime } from './parts'
import { bytes, type Hours, KINDS, type Kind, latest } from './usage'

type Limits = { memory_mb?: number | null; cpu_milli?: number | null }

const icons = { cpu: Cpu, memory: MemoryStick, received: Download, sent: Upload }

/** What an app, database, Compose project or one-click service used over time. */
export function ServiceUsage({ service }: { service: Service }) {
  const [hours, setHours] = useState<Hours>(24)
  const history = useServiceHistory(service.id, hours)
  // The points of a long chart are averages of hours, so the newest minute is read by itself.
  const newest = useServiceHistory(service.id, 1).data
  const limits = service.settings as Limits | null
  return (
    <Load query={history}>
      {(found) => (
        <div className="flex flex-col gap-4">
          <Measuring on={found.on} some={found.items.length > 0} />
          {/* A shorter time can be empty while a longer one is not. */}
          {(found.on || found.items.length > 0 || hours !== 24) && (
            <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-2">
              <PickTime hours={hours} choose={setHours} />
              {found.items.length > 0 && <Span history={found} />}
            </div>
          )}
          {found.items.length > 0 && (
            <div className="grid gap-4 lg:grid-cols-2">
              {(['cpu', 'memory', 'received', 'sent'] as const).map((kind) => (
                <Box
                  key={kind}
                  title={KINDS[kind].title}
                  icon={icons[kind]}
                  about={aboutOf(kind, found, limits)}
                  actions={<Now text={latest(newest, kind)} />}
                >
                  <Chart history={found} kind={kind} limit={limitOf(kind, limits)} />
                </Box>
              ))}
            </div>
          )}
        </div>
      )}
    </Load>
  )
}

const Now = ({ text }: { text: string | undefined }) =>
  text && (
    <span className="px-2 tabular-nums">
      {text} <span className="text-muted">now</span>
    </span>
  )

/** In the unit of the chart. */
function limitOf(kind: Kind, limits: Limits | null): number | undefined {
  if (kind === 'cpu') return limits?.cpu_milli || undefined
  if (kind === 'memory') return (limits?.memory_mb ?? 0) * 1024 ** 2 || undefined
  return undefined
}

/** The limit, or how much traffic it was in all. */
function aboutOf(kind: Kind, { items }: UsageHistory, limits: Limits | null) {
  if (kind === 'cpu' || kind === 'memory') {
    const limit = limitOf(kind, limits)
    return limit && `Limit: ${KINDS[kind].word(limit)}`
  }
  const name = kind === 'received' ? 'net_in_bytes' : 'net_out_bytes'
  return `${bytes(items.reduce((sum, one) => sum + one[name], 0))} in all`
}
