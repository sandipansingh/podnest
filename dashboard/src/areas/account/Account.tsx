import { useState } from 'react'
import { api } from '../../api/client'
import type { Me } from '../../api/schema'
import { Load, Screen } from '../../ui'
import { Face, List, Section } from '../teams/parts'
import { AskAgain } from './again'
import { DeleteAccount } from './DeleteAccount'
import { LinkedAccounts } from './LinkedAccounts'
import { Email, Name } from './NameAndEmail'
import { Passkeys } from './Passkeys'
import { Password } from './Password'
import { Sessions } from './Sessions'
import { RecoveryCodes, TwoFactorCodes } from './TwoFactorCodes'

export default function Account() {
  const me = api.useQuery('get', '/me')
  return (
    <Screen
      title="Your account"
      icon={me.data && <Face name={me.data.name} large />}
      about={me.data && `${me.data.name}, ${me.data.email}`}
    >
      <Load query={me}>{(person) => <Parts me={person} />}</Load>
    </Screen>
  )
}

function Parts({ me }: { me: Me }) {
  const [codes, setCodes] = useState<string[]>()
  return (
    <AskAgain me={me}>
      {codes && <RecoveryCodes codes={codes} close={() => setCodes(undefined)} />}
      <Section title="You">
        <List>
          <Name me={me} />
          <Email me={me} />
        </List>
      </Section>
      <Section title="How you sign in">
        <List>
          <Password me={me} />
          <TwoFactorCodes me={me} show={setCodes} />
        </List>
      </Section>
      <div className="grid items-start gap-6 xl:grid-cols-2">
        <Passkeys />
        <LinkedAccounts email={me.email} />
      </div>
      <Sessions />
      <Section title="Leave Podnest">
        <List>
          <DeleteAccount me={me} />
        </List>
      </Section>
    </AskAgain>
  )
}
