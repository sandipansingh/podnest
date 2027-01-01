import { useMutation } from '@tanstack/react-query'
import { useState } from 'react'
import { client } from '../../api/client'
import type { Me } from '../../api/schema'
import { Button } from '../../ui'
import { Confirm } from '../../ui/changes'
import { Row } from '../../ui/Table'
import { useAgain } from './again'

export function DeleteAccount({ me }: { me: Me }) {
  const [asking, setAsking] = useState(false)
  const again = useAgain()
  const remove = useMutation({
    mutationFn: () => again(() => client.DELETE('/me')),
    // A new page load, so nothing of this person stays in memory.
    onSuccess: () => window.location.assign('/sign-in'),
  })
  return (
    <Row title="Delete account" about="Your teams and their projects stay.">
      <Button look="danger-soft" onClick={() => setAsking(true)}>
        Delete account
      </Button>
      {asking && (
        <Confirm
          look="danger"
          title={`Delete the account ${me.email}?`}
          action="Delete account"
          pending={remove.isPending || remove.isSuccess}
          error={remove.error}
          onConfirm={() => remove.mutate()}
          close={() => {
            remove.reset()
            setAsking(false)
          }}
        >
          <p>
            You leave all teams, and your API keys and passkeys are deleted. What you did stays in
            the history of your teams. This cannot be undone.
          </p>
        </Confirm>
      )}
    </Row>
  )
}
