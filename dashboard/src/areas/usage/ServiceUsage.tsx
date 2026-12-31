import { ArrowDownToLine, ArrowUpFromLine, Cpu, MemoryStick } from 'lucide-react'
import { useState } from 'react'
import type { Service, UsageHistory } from '../../api/schema'
import { Load } from '../../ui'
import { Box } from '../servers/parts'
import { Chart } from './Chart'
import { useServiceHistory } from './data'
import { Measuring, PickTime } from './parts'
import { bytes, cores, type Hours, KINDS, type Kind } from './usage'

type Limits = { memory_mb?: number | null; cpu_milli?: number | null }

const icons = { cpu: Cpu, memory: MemoryStick, received: ArrowDownToLine, sent: ArrowUpFromLine }

/** What an app, database, Compose project or one-click service used over time. */
export function ServiceUsage({ service }: { service: Service }) {
  const [hours, setHours] = useState<Hours>(24)
  const history = useServiceHistory(service.id, hours)
  return (
    <Load query={history}>
      {(found) => (
        <div className="flex flex-col gap-4">
          <Measuring on={found.on} some={found.items.length > 0} />
          {/* A shorter time can be empty while a longer one is not. */}
          {(found.on || found.items.length > 0 || hours !== 24) && (
            <PickTime hours={hours} choose={setHours} />
          )}
          {found.items.length > 0 && (
            <div className="grid gap-4 lg:grid-cols-2">
              {(['cpu', 'memory', 'received', 'sent'] as const).map((kind) => (
                <Box
                  key={kind}
                  title={KINDS[kind].title}
                  icon={icons[kind]}
                  about={aboutOf(kind, found, service.settings as Limits | null)}
                >
                  <Chart history={found} kind={kind} />
                </Box>
              ))}
            </div>
          )}
        </div>
      )}
    </Load>
  )
}

/** The limit, or how much traffic it was in all. */
function aboutOf(kind: Kind, { items }: UsageHistory, limits: Limits | null) {
  if (kind === 'cpu') return limits?.cpu_milli ? `Limit: ${cores(limits.cpu_milli)}` : undefined
  if (kind === 'memory') {
    return limits?.memory_mb ? `Limit: ${bytes(limits.memory_mb * 1024 ** 2)}` : undefined
  }
  const name = kind === 'received' ? 'net_in_bytes' : 'net_out_bytes'
  return `${bytes(items.reduce((sum, one) => sum + one[name], 0))} in all`
}
