import { ExternalLink } from 'lucide-react'
import { type ReactNode, useState } from 'react'
import type { Service } from '../../api/schema'
import { Button, buttonLook } from '../../ui'
import { Copy } from '../../ui/Copy'
import { Status } from '../../ui/Status'
import { Steps, Window } from '../../ui/Window'
import { DnsAccount, RemoveRecords } from './DnsAccount'
import { StarCertificate } from './StarCertificate'
import { UseAnyway } from './UseAnyway'
import {
  addressOf,
  type DnsRecord,
  type Domain,
  madeAt,
  problemOf,
  readRecord,
  stateOf,
  type Step,
} from './domain'
import { isStar, recordNames } from './host'
import { ORIGIN, type Tunnel, useTunnel } from './tunnel'

type Props = { app: Service; domain: Domain; mayChange: boolean; close: () => void }

/** What a person can do until a domain works. It stays open and shows when it does. */
export function SetUpDomain({ app, domain, mayChange, close }: Props) {
  const tunnel = useTunnel(app.server_id)
  const [removing, setRemoving] = useState(false)
  const dns = domain.dns_account
  const { step, word, look } = stateOf(domain.status)
  const done = step === 'done'
  const address = addressOf(domain)
  const steps = [
    ...(domain.proof_record
      ? [{ title: `Prove that ${domain.host} is yours`, children: <Proof domain={domain} /> }]
      : []),
    ...(done ? [] : tunnel ? tunnelSteps(domain, tunnel) : dnsSteps(domain, step)),
  ]
  if (removing && dns) {
    return <RemoveRecords app={app} domain={domain} dns={dns} close={() => setRemoving(false)} />
  }
  return (
    <Window title={domain.host} wide close={close}>
      <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
        <Status look={look} announce={`${domain.host}: ${word}`}>
          {word}
        </Status>
        <span className="text-muted">
          {done ? `Visitors reach ${app.name} here.` : 'This page checks again by itself.'}
        </span>
      </div>
      {domain.problem && (
        <p className="rounded-sm bg-failed-bg px-3 py-2 wrap-anywhere text-failed">
          {problemOf(domain)}
        </p>
      )}
      {dns && (
        <DnsAccount
          app={app}
          domain={domain}
          dns={dns}
          mayChange={mayChange}
          remove={() => setRemoving(true)}
        />
      )}
      <StarCertificate app={app} domain={domain} mayChange={mayChange} />
      {steps.length > 0 && <Steps steps={steps} />}
      {!done && !tunnel && <StillNot domain={domain} step={step} />}
      {(domain.used_anyway || (step === 'dns' && !tunnel)) && (
        <UseAnyway app={app} domain={domain} mayChange={mayChange} />
      )}
      <div className="flex justify-end gap-2 border-t border-line pt-4">
        <Button look="plain" onClick={close}>
          Close
        </Button>
        {done && address && (
          <a href={address} target="_blank" rel="noreferrer" className={buttonLook()}>
            <ExternalLink size={16} />
            Open
          </a>
        )}
      </div>
    </Window>
  )
}

const tunnelSteps = (domain: Domain, tunnel: Tunnel) => [
  {
    title: 'Lead visitors through your Cloudflare Tunnel',
    children: <ThroughTunnel host={domain.host} tunnel={tunnel} />,
  },
]

const dnsSteps = (domain: Domain, step: Step) => [
  ...(step === 'certificate'
    ? []
    : [{ title: 'Lead the domain to your server', children: <SetRecord domain={domain} /> }]),
  ...(isStar(domain.host) ? [] : [certificateStep(step)]),
]

const certificateStep = (step: Step) => ({
  title: 'Podnest gets the certificate for HTTPS',
  children: (
    <p className="text-muted">
      {step === 'certificate'
        ? 'The DNS record is right. This usually takes about a minute.'
        : 'You do nothing here. It starts when the record works, and takes about a minute.'}
    </p>
  ),
})

function StillNot({ domain, step }: { domain: Domain; step: Step }) {
  const record = readRecord(domain.dns_record)
  return (
    <details open={step === 'failed'} className="rounded-md border border-line bg-raised px-4 py-3">
      <summary className="cursor-pointer font-medium">It still does not work</summary>
      <ul className="mt-3 flex list-disc flex-col gap-2 pl-5 text-muted">
        {step !== 'certificate' && (
          <>
            <li>
              A new record often works after a few minutes. If you changed an old one, it can take
              up to two days until everyone sees it.
            </li>
            <li>
              Look for other A, AAAA or CNAME records with the same name, and delete them. They lead
              visitors somewhere else.
            </li>
            {record && (
              <li>
                <p className="mb-2">
                  See what the internet knows. This should answer {record.value}:
                </p>
                <Copy
                  text={`dig +short ${record.type} ${domain.host.replace('*', 'any')}`}
                  label="the command"
                />
              </li>
            )}
          </>
        )}
        <li>
          Ports 80 and 443 of the server must be open to everyone. Check the firewall at your
          server&apos;s provider too.
        </li>
        <li>
          If the DNS is at Cloudflare, set the record to &quot;DNS only&quot; until the domain is
          live.
        </li>
        <li>
          If the domain has CAA records, one of them must allow letsencrypt.org, or there is no
          certificate.
        </li>
      </ul>
    </details>
  )
}

/** Whether Podnest could create this record, so that adding it by hand is only the other way. */
const isOffered = ({ dns_account }: Domain, record: string | null | undefined) =>
  Boolean(record && dns_account?.missing.includes(record))

function SetRecord({ domain }: { domain: Domain }) {
  const record = readRecord(domain.dns_record)
  const account = madeAt(domain, domain.dns_record)
  if (account) return <ByPodnest account={account} />
  if (record) {
    return (
      <>
        <p className="text-muted">
          {isOffered(domain, domain.dns_record) ? 'Or add this record yourself' : 'Add this record'}{' '}
          where you manage the DNS of {domain.host}, often where you bought it.
        </p>
        <RecordParts record={record} zone={domain.dns_account?.zone} />
      </>
    )
  }
  return domain.dns_record ? (
    <>
      <p className="text-muted">Set this where you manage the DNS of {domain.host}.</p>
      <Copy text={domain.dns_record} label="the record" />
    </>
  ) : (
    <p className="text-muted">
      The DNS of {domain.host} must lead to this server. Add an A record with the server&apos;s
      public IP address where you manage the domain.
    </p>
  )
}

/** On an install with several teams, a name belongs to the team that proves it with a record. */
function Proof({ domain }: { domain: Domain }) {
  const text = domain.proof_record ?? ''
  const record = readRecord(text)
  const account = madeAt(domain, text)
  if (account) return <ByPodnest account={account} />
  return (
    <>
      <p className="text-muted">
        {isOffered(domain, text) ? 'Or add this record yourself' : 'Add this record'} where you
        manage its DNS, besides any other record it needs. Without it, Podnest removes the domain
        after 7 days.
      </p>
      {record ? (
        <RecordParts record={record} zone={domain.dns_account?.zone} />
      ) : (
        <Copy text={text} label="the record" />
      )}
    </>
  )
}

const ByPodnest = ({ account }: { account: string }) => (
  <p className="text-muted">
    You do nothing here. Podnest created the record at {account}. It often works after a few
    minutes.
  </p>
)

function RecordParts({ record, zone }: { record: DnsRecord; zone?: string }) {
  const [short, full] = recordNames(record.name, zone)
  const of = `of the ${record.type} record`
  return (
    <dl className="flex flex-col gap-2">
      <Part name="Type">
        <Copy text={record.type} label={`the type ${of}`} />
      </Part>
      <Part name="Name">
        <Copy text={short} label={`the name ${of}`} />
        <p className="mt-1 wrap-anywhere text-muted">Some providers want the full name: {full}</p>
      </Part>
      <Part name="Value">
        <Copy text={record.value} label={`the value ${of}`} />
      </Part>
    </dl>
  )
}

function Part({ name, children }: { name: string; children: ReactNode }) {
  return (
    <div className="grid gap-x-4 gap-y-1 sm:grid-cols-[4rem_1fr]">
      <dt className="flex items-center text-muted sm:h-11">{name}</dt>
      <dd className="min-w-0">{children}</dd>
    </div>
  )
}

function ThroughTunnel({ host, tunnel }: { host: string; tunnel: Tunnel }) {
  const problems = tunnel.problems.filter((problem) => !problem.host || problem.host === host)
  return (
    <>
      {tunnel.through === 'account' ? (
        <p className="text-muted">
          Podnest sets the DNS record there by itself, if the domain is in the same Cloudflare
          account.
        </p>
      ) : (
        <>
          <p className="text-muted">
            You made the tunnel at Cloudflare. Add {host} to it there, with this address as its
            service.
          </p>
          <Copy text={ORIGIN} label="the address" />
        </>
      )}
      {tunnel.state !== 'connected' && <p>The tunnel is not connected yet.</p>}
      {problems.map((problem) => (
        <p key={problem.message} className="text-failed">
          {problem.message}
        </p>
      ))}
    </>
  )
}
