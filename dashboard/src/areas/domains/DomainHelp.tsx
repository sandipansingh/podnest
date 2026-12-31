import type { ReactNode } from 'react'
import { Copy } from './Copy'
import { type DnsRecord, type Domain, readRecord, type Step } from './domain'
import { recordNames } from './host'
import { ORIGIN, type Tunnel } from './tunnel'

type Props = { domain: Domain; step: Step; tunnel: Tunnel | undefined }

/** What a person can do while a domain does not work yet. */
export function DomainHelp({ domain, step, tunnel }: Props) {
  if (tunnel) return <ThroughTunnel host={domain.host} tunnel={tunnel} />
  const record = readRecord(domain.dns_record)
  return (
    <div className="flex flex-col gap-4 border-t border-line pt-4">
      {step === 'certificate' ? (
        <p>
          The DNS record is right. Podnest is getting the certificate for HTTPS, which usually takes
          about a minute.
        </p>
      ) : (
        <SetRecord domain={domain} record={record} />
      )}
      <details open={step === 'failed'}>
        <summary className="cursor-pointer">It still does not work</summary>
        <ul className="mt-2 flex list-disc flex-col gap-2 pl-5 text-muted">
          {step !== 'certificate' && (
            <>
              <li>
                A new record often works after a few minutes. If you changed an old one, it can take
                up to two days until everyone sees it.
              </li>
              <li>
                Look for other A, AAAA or CNAME records with the same name, and delete them. They
                lead visitors somewhere else.
              </li>
              {record && (
                <li>
                  See what the internet knows. This should answer {record.value}:{' '}
                  <Copy text={`dig +short ${record.type} ${domain.host}`} label="the command" />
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
      <p className="text-muted">This page checks again by itself.</p>
    </div>
  )
}

function SetRecord({ domain, record }: { domain: Domain; record: DnsRecord | undefined }) {
  if (!record) {
    return domain.dns_record ? (
      <>
        <p>Set this where you manage the DNS of {domain.host}:</p>
        <Copy text={domain.dns_record} label="the record" />
      </>
    ) : domain.proof_record ? null : (
      <p>
        The DNS of {domain.host} must lead to this server. Add an A record with the server&apos;s
        public IP address where you manage the domain.
      </p>
    )
  }
  return (
    <>
      <p>Add this record where you manage the DNS of {domain.host}, often where you bought it:</p>
      <RecordParts record={record} />
    </>
  )
}

/** On an install with several teams, a name belongs to the team that proves it with a record. */
export function ProofRecord({ host, text }: { host: string; text: string }) {
  const record = readRecord(text)
  return (
    <div className="flex flex-col gap-4 border-t border-line pt-4">
      <p>
        Prove that {host} is yours. Add this record where you manage its DNS, besides any other
        record it needs. Without it, Podnest removes the domain after 7 days.
      </p>
      {record ? <RecordParts record={record} /> : <Copy text={text} label="the record" />}
    </div>
  )
}

function RecordParts({ record }: { record: DnsRecord }) {
  const [short, full] = recordNames(record.name)
  const of = `of the ${record.type} record`
  return (
    <dl className="grid grid-cols-[auto_1fr] items-center gap-x-6 gap-y-2">
      <Part name="Type">
        <code className="font-mono">{record.type}</code>
      </Part>
      <Part name="Name">
        <Copy text={short} label={`the name ${of}`} />
        <span className="text-muted">Some providers want the full name: {full}</span>
      </Part>
      <Part name="Value">
        <Copy text={record.value} label={`the value ${of}`} />
      </Part>
    </dl>
  )
}

function Part({ name, children }: { name: string; children: ReactNode }) {
  return (
    <>
      <dt className="text-muted">{name}</dt>
      <dd>{children}</dd>
    </>
  )
}

function ThroughTunnel({ host, tunnel }: { host: string; tunnel: Tunnel }) {
  const problems = tunnel.problems.filter((problem) => !problem.host || problem.host === host)
  return (
    <div className="flex flex-col gap-3 border-t border-line pt-4">
      {tunnel.through === 'account' ? (
        <p>
          Visitors come through your Cloudflare Tunnel. Podnest sets the DNS record there by itself,
          if the domain is in the same Cloudflare account.
        </p>
      ) : (
        <>
          <p>
            Visitors come through the tunnel you made at Cloudflare. Add {host} to it there, with
            this address as its service:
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
    </div>
  )
}
