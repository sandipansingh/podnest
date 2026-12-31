import { useParams } from '@tanstack/react-router'
import { api } from '../../api/client'
import { Load, Screen } from '../../ui'
import AppLogs from './AppLogs'

/** The logs of one app without the rest of its page, such as for a window of its own. */
export default function AppLogsPage() {
  const { serviceId = '' } = useParams({ strict: false })
  const app = api.useQuery('get', '/services/{id}', { params: { path: { id: serviceId } } })
  return (
    <Screen title={app.data ? `Logs of ${app.data.name}` : 'Logs'}>
      <Load query={app}>{(data) => <AppLogs app={data} />}</Load>
    </Screen>
  )
}
