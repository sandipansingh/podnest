import { useState } from 'react'
import { api } from '../../api/client'
import type { Service } from '../../api/schema'
import { Button } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { List, Row } from '../../ui/Table'
import { useRefresh } from '../projects/data'
import { useTemplate } from '../templates/data'
import { templateOf } from '../templates/words'
import { type Domain, mainAddressChoices } from './domain'

/**
 * Most one-click services keep their own address in their settings, for links, sign-ins and mails.
 * A domain that is added later leads to them, but they do not know it before it is chosen here.
 */
export function MainAddress({ app, domains }: { app: Service; domains: Domain[] }) {
  const [chosen, setChosen] = useState<string>()
  const refresh = useRefresh()
  const change = api.useMutation('put', '/services/{id}/main-address', {
    onSuccess: async (answer) => {
      setChosen(undefined)
      offerUndo(`${app.name} starts again with its new main address.`, answer)
      await refresh()
    },
  })
  const { now, others } = mainAddressChoices(app, domains)
  const template = useTemplate(templateOf(app)).data
  if (others.length === 0 || !template?.uses_address) return null
  return (
    <>
      <List label="Main address">
        {others.map((host) => (
          <Row
            key={host}
            title={`${host} is not the main address`}
            about={
              now
                ? `${app.name} uses ${now} in its links and sign-ins.`
                : `Before that, ${app.name} uses an address that does not lead to it in its links and sign-ins.`
            }
          >
            <Button look="plain" onClick={() => setChosen(host)}>
              Use {host} as the main address
            </Button>
          </Row>
        ))}
      </List>
      {chosen && (
        <Confirm
          look="warn"
          title={`Use ${chosen} as the main address?`}
          action="Use it and start again"
          pending={change.isPending}
          error={change.error}
          onConfirm={() =>
            change.mutate({ params: { path: { id: app.id } }, body: { host: chosen } })
          }
          close={() => {
            change.reset()
            setChosen(undefined)
          }}
        >
          <p>
            {app.name} is offline while its data is copied and it starts again, with its newest
            tested version. If that does not work, the version you have now comes back.
          </p>
          <p>
            Whoever is signed in may have to sign in again. The other addresses still lead to it.
          </p>
        </Confirm>
      )}
    </>
  )
}
