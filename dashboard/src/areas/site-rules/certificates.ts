/** Whether a certificate for these names works at a host. A star stands for one part of a name. */
export function covers(names: string[], host: string) {
  const above = host.slice(host.indexOf('.') + 1)
  return names.some((name) => (name.startsWith('*.') ? name.slice(2) === above : name === host))
}

/** Such as "Ends on 31 March 2027", or that it has ended. */
export function endOf(expires_at: number, now = Date.now()) {
  const day = new Date(expires_at).toLocaleDateString('en-GB', { dateStyle: 'long' })
  return expires_at <= now ? `Ended on ${day}` : `Ends on ${day}`
}
