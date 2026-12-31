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

/** `www.shop.com` for `shop.com` and the other way round. Nothing for other subdomains. */
export function otherWww(host: string): string | undefined {
  if (host.startsWith('www.')) return host.slice(4)
  return host.split('.').length === 2 ? `www.${host}` : undefined
}

/**
 * What to type as the name of a DNS record. Most providers want only the part before the domain.
 * For endings such as `.co.uk` the short form is a guess, so the full name is always shown too.
 */
export function recordNames(host: string): [short: string, full: string] {
  const short = host.split('.').slice(0, -2).join('.')
  return [short || '@', host]
}
