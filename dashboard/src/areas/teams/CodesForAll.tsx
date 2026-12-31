import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { api } from '../../api/client'
import type { Team, TeamTwoFactor } from '../../api/schema'
import { Button, Load } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { Status } from '../../ui/Status'
import { List, Row } from '../../ui/Table'
import { useRefresh } from '../projects/data'
import { Section } from './parts'

/** The rule that everyone in the team needs two-factor codes. */
export function CodesForAll({ team }: { team: Team }) {
  const rule = api.useQuery('get', '/teams/{id}/two-factor', { params: { path: { id: team.id } } })
  return (
    <Section title="Two-factor codes for everyone">
      <Load query={rule}>{(found) => <Rule team={team} rule={found} />}</Load>
    </Section>
  )
}

function Rule({ team, rule }: { team: Team; rule: TeamTwoFactor }) {
  const [asking, setAsking] = useState(false)
  const own = api.useQuery('get', '/me').data?.two_factor
  const refresh = useRefresh()
  const change = api.useMutation('put', '/teams/{id}/two-factor', {
    onSuccess: async (answer) => {
      offerUndo(
        rule.required
          ? 'The team no longer requires two-factor codes.'
          : 'The team now requires two-factor codes.',
        answer,
      )
      setAsking(false)
      await refresh()
    },
  })
  const on = rule.required
  const missing = rule.without_codes.map((person) => person.name)
  return (
    <List>
      <Row
        title={<Status look={on ? 'live' : 'asleep'}>{on ? 'On' : 'Off'}</Status>}
        about={
          <div className="mt-2 flex flex-col gap-1">
            <p>
              {on
                ? 'Whoever has no codes can sign in, but reaches nothing of this team until they set them up.'
                : 'Everyone decides alone whether Podnest asks them for a code from their phone.'}
            </p>
            {on && missing.length > 0 && (
              <p className="wrap-anywhere">Still without codes: {missing.join(', ')}</p>
            )}
            {!on && own === false && (
              <p>
                First switch on the codes for{' '}
                <Link to="/account" className="text-text underline">
                  your own account
                </Link>
                .
              </p>
            )}
          </div>
        }
      >
        <Button look="warn-soft" disabled={!on && !own} onClick={() => setAsking(true)}>
          {on ? 'Stop requiring codes' : 'Require codes'}
        </Button>
      </Row>
      {asking && (
        <Confirm
          look="warn"
          title={
            on
              ? `Stop requiring two-factor codes in ${team.name}?`
              : `Require two-factor codes in ${team.name}?`
          }
          action={on ? 'Stop requiring codes' : 'Require codes from everyone'}
          pending={change.isPending}
          error={change.error}
          onConfirm={() =>
            change.mutate({ params: { path: { id: team.id } }, body: { required: !on } })
          }
          close={() => {
            change.reset()
            setAsking(false)
          }}
        >
          {on ? (
            <p>People without codes can then reach the team again, and so can their API keys.</p>
          ) : (
            <>
              <p>
                {missing.length === 0
                  ? 'Everyone in the team has codes already.'
                  : 'These people have no codes. They and their API keys cannot reach the team until they set them up:'}
              </p>
              {missing.length > 0 && (
                <p className="font-medium wrap-anywhere">{missing.join(', ')}</p>
              )}
              <p>Everyone who has codes is signed out, you too, and signs in again with one.</p>
            </>
          )}
        </Confirm>
      )}
    </List>
  )
}
