import type { Service } from '../../api/schema'
import { LiveLog } from './LiveLog'

export default function AppLogs({ app }: { app: Service }) {
  return <LiveLog of={{ service: app.id }} name={app.slug} />
}
