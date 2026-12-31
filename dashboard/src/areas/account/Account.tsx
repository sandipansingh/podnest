import { api } from '../../api/client'
import type { Me } from '../../api/schema'
import { Load, Screen } from '../../ui'
import { AskAgain } from './again'
import { LinkedAccounts } from './LinkedAccounts'
import { Passkeys } from './Passkeys'
import { Password } from './Password'
import { Sessions } from './Sessions'
import { TwoFactorCodes } from './TwoFactorCodes'

export default function Account() {
  const me = api.useQuery('get', '/me')
  return (
    <Screen title="Your account">
      <Load query={me}>{(person) => <Parts me={person} />}</Load>
    </Screen>
  )
}

function Parts({ me }: { me: Me }) {
  return (
    <AskAgain me={me}>
      <div className="flex flex-col gap-10">
        <p className="break-words">
          {me.name} <span className="text-muted">{me.email}</span>
        </p>
        <Password me={me} />
        <Passkeys />
        <TwoFactorCodes on={me.two_factor} />
        <LinkedAccounts email={me.email} />
        <Sessions />
      </div>
    </AskAgain>
  )
}
