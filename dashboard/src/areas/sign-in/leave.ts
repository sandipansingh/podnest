/**
 * Opens a login page at a provider. A team's owner chooses the provider, and the provider names
 * the page, so it may also be `javascript:`, which would run in the dashboard.
 */
export function openLoginPage(url: string) {
  const protocol = URL.canParse(url) ? new URL(url).protocol : ''
  if (protocol !== 'https:' && protocol !== 'http:') {
    throw new Error('The login page of this provider is not a web address. Tell your team’s owner.')
  }
  window.location.assign(url)
}
