type Answer = { host: string; problem?: undefined } | { host?: undefined; problem: string }

const label = /^(?!-)[a-z0-9-]{1,63}(?<!-)$/

/** The domain in what a person typed or pasted, which is often a whole address. */
export function readHost(text: string): Answer {
  const typed = text.trim()
  if (typed === '') return { problem: 'Enter a domain, such as shop.com.' }
  if (typed.includes('*')) return { problem: 'Write one name here, without a *.' }
  const odd = { problem: 'This is not a domain. Write it like shop.com or www.shop.com.' }
  let url: URL
  try {
    url = new URL(/^https?:\/\//i.test(typed) ? typed : `https://${typed}`)
  } catch {
    return odd
  }
  if (url.username || url.password) return odd
  const host = url.hostname.replace(/\.$/, '')
  if (host.startsWith('[') || /^[\d.]+$/.test(host)) {
    return { problem: 'This is an IP address. Enter a domain, such as shop.com.' }
  }
  const labels = host.split('.')
  if (labels.length < 2 || host.length > 253 || !labels.every((part) => label.test(part))) {
    return odd
  }
  return { host }
}

/** The same, or all names below a domain, such as `*.shop.com`. */
export function readName(text: string): Answer {
  const typed = text.trim()
  const base = typed.replace(/^(https?:\/\/)?\*\./i, '')
  const answer = readHost(base)
  if (base === typed || answer.problem !== undefined) return answer
  return { host: `*.${answer.host}` }
}

export const isStar = (host: string) => host.startsWith('*.')

/** Endings such as `.co.uk`, below which people buy their domains. The whole list has thousands. */
const COMMON_ENDING = /^(ac|co|com|edu|gob|gov|net|org)\.[a-z]{2}$/
const OTHER_ENDINGS = new Set(
  (
    'me.uk ltd.uk plc.uk id.au geek.nz or.jp ne.jp or.kr or.at or.id web.id my.id web.za ' +
    'gen.tr web.tr gen.in firm.in ind.in ind.br'
  ).split(' '),
)

/** The domain that somebody bought, such as `shop.com` for `blog.shop.com`. */
function bought(host: string) {
  const parts = host.split('.')
  const ending = parts.slice(-2).join('.')
  const isLong = COMMON_ENDING.test(ending) || OTHER_ENDINGS.has(ending)
  return parts.slice(isLong ? -3 : -2).join('.')
}

/** `www.shop.com` for `shop.com` and the other way round. Nothing for other subdomains. */
export function otherWww(host: string): string | undefined {
  if (host.startsWith('www.')) return host.slice(4)
  return bought(host) === host ? `www.${host}` : undefined
}

/**
 * What to type as the name of a DNS record. Most providers want only the part before the domain.
 * `zone` is the domain at the DNS provider, if Podnest knows it. Without it, the short form is a
 * guess for rare endings, so the full name is always shown too.
 */
export function recordNames(host: string, zone?: string): [short: string, full: string] {
  const isBelow = zone && (host === zone || host.endsWith(`.${zone}`))
  const domain = isBelow ? zone : bought(host)
  return [host === domain ? '@' : host.slice(0, -domain.length - 1), host]
}
