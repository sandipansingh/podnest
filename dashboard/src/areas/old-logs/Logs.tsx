import { History, Radio } from 'lucide-react'
import { useState } from 'react'
import { Choices } from '../../ui/Tabs'
import { LiveLog } from '../logs/LiveLog'
import { OldLogs, type Of } from './OldLogs'

/** The log of a service: as it is written now, and what was saved before. */
export function Logs({ copies, ...props }: Of & { copies?: number }) {
  const { service, part, name } = props
  const [chosen, choose] = useState<'live' | 'older'>('live')
  return (
    <div className="flex flex-col gap-4">
      <Choices
        label="Which lines"
        choices={[
          { id: 'live', title: 'Live', icon: Radio },
          { id: 'older', title: 'Older logs', icon: History },
        ]}
        chosen={chosen}
        choose={choose}
      />
      {chosen === 'live' ? (
        // So that the newest line is on the screen together with the choices above.
        <div className="h-[58dvh] min-h-96">
          <LiveLog
            of={{ service: service.id, part }}
            name={name}
            copies={copies}
            hidesErr={service.kind === 'database'}
            fill
          />
        </div>
      ) : (
        <OldLogs {...props} />
      )}
    </div>
  )
}
