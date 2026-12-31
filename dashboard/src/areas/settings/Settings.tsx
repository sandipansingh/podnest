import { type ReactNode, useId } from 'react'
import { useCan } from '../../api/access'
import { api, codeOf } from '../../api/client'
import { Empty, Load, Screen } from '../../ui'
import { OwnLook } from './OwnLook'
import { SignInProviders } from './SignInProviders'
import { Updates } from './Updates'

export default function Settings() {
  const can = useCan()
  const settings = api.useQuery('get', '/settings')
  const mayEdit = can('settings.update')
  return (
    <Screen title="Settings">
      {codeOf(settings.error) === 'forbidden' ? (
        <Empty>
          These settings are for the whole install. Only people in its first team can see them.
        </Empty>
      ) : (
        <Load query={settings}>
          {({ values, dashboard_domain, apps_domain }) => (
            <>
              <Section title="Name, logo and colors">
                <OwnLook values={values} mayEdit={mayEdit} />
              </Section>
              <Section title="Addresses">
                <dl className="grid max-w-lg gap-x-6 gap-y-1 sm:grid-cols-[auto_1fr]">
                  <dt className="text-muted">Dashboard</dt>
                  <dd className="break-words">{dashboard_domain ?? 'Not set'}</dd>
                  <dt className="text-muted">Apps</dt>
                  <dd className="break-words">
                    {apps_domain ? `Each app gets an address below ${apps_domain}` : 'Not set'}
                  </dd>
                </dl>
                <p className="text-muted">These were set when Podnest was installed.</p>
              </Section>
              <Section title="Sign-in with other accounts">
                <SignInProviders domain={dashboard_domain} />
              </Section>
            </>
          )}
        </Load>
      )}
      <Section title="Version and updates">
        <Updates automatic={settings.data && settings.data.values['updates.automatic'] === true} />
      </Section>
    </Screen>
  )
}

function Section({ title, children }: { title: string; children: ReactNode }) {
  const id = useId()
  return (
    <section aria-labelledby={id} className="flex flex-col gap-3">
      <h2 id={id} className="font-medium">
        {title}
      </h2>
      {children}
    </section>
  )
}
