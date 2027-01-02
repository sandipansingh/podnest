import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import { buttonLook, Load } from '../../ui'
import { Facts, Section } from '../../ui/Card'
import { AddressLook } from './AddressLook'
import { useChangeSettings } from './data'
import { type Look, lookOf } from './look'
import { LookForm, SaveLook } from './OwnLook'
import { Prometheus } from './Prometheus'
import { isForbidden, OnlyFirstTeam, Page } from './Page'

type Values = Record<string, unknown>

export default function General() {
  const settings = api.useQuery('get', '/settings')
  if (isForbidden(settings.error)) {
    return (
      <Page>
        <OnlyFirstTeam />
      </Page>
    )
  }
  if (!settings.data) return <Page>{<Load query={settings}>{() => null}</Load>}</Page>
  const { values, dashboard_domain, apps_domain } = settings.data
  const saved = lookOf(values)
  return (
    <WithLook
      // New values from the server, for example after an undo, start the form again.
      key={JSON.stringify(saved)}
      saved={saved}
      values={values}
      domains={{ dashboard: dashboard_domain, apps: apps_domain }}
    />
  )
}

type Props = {
  saved: Look
  values: Values
  domains: { dashboard?: string | null | undefined; apps?: string | null | undefined }
}

function WithLook({ saved, values, domains }: Props) {
  const mayEdit = useCan()('settings.update')
  const [look, setLook] = useState(saved)
  const save = useChangeSettings('The look was changed.')
  return (
    <Page actions={mayEdit && <SaveLook saved={saved} look={look} pending={save.isPending} />}>
      <LookForm saved={saved} look={look} change={setLook} save={save} mayEdit={mayEdit} />
      <Section
        title="Addresses"
        actions={
          <Link to="/settings/domains" className={buttonLook('plain')}>
            Change domains
          </Link>
        }
      >
        <Facts
          facts={[
            { title: 'Dashboard', value: <Address text={domains.dashboard} /> },
            { title: 'Apps', value: <Address text={domains.apps && `*.${domains.apps}`} /> },
          ]}
        />
      </Section>
      <AddressLook on={values['address.look'] !== false} mayEdit={mayEdit} />
      <Prometheus
        on={values['metrics.enabled'] === true}
        domain={domains.dashboard}
        mayEdit={mayEdit}
      />
    </Page>
  )
}

const Address = ({ text }: { text: string | null | undefined }) =>
  text ? (
    <span className="font-mono" title={text}>
      {text}
    </span>
  ) : (
    'Not set'
  )
