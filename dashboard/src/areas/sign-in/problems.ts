/** The codes of `Problem` in `sso/sign_in.rs` and `sign_in_with/flow.rs`, in crates/api. */
const TEXTS = new Map([
  ['off', 'This way to sign in does not exist or is switched off. Ask an owner of your team.'],
  [
    'unavailable',
    'The login page cannot be reached, or its settings here are wrong. Try again, and ask an owner of your team if it stays like this.',
  ],
  ['too_many', 'Too many people are signing in at once. Wait a minute and try again.'],
  ['expired', 'This took too long, or it was started in another browser. Try again.'],
  ['refused', 'The login page did not confirm who you are. Try again.'],
  [
    'unknown',
    'Nobody here uses this account to sign in. If you have an account here, sign in another way and connect this one on your account page. Otherwise ask an owner of your team for an invite.',
  ],
  [
    'unverified',
    'Your company did not confirm your email. If you have an account here, sign in another way and connect it on your account page. Otherwise use the link of your invite.',
  ],
  [
    'changed',
    'Another company account was used with this email before. Sign in another way and connect it on your account page, or ask an owner of your team.',
  ],
  [
    'other_teams',
    'You are in other teams too. Sign in another way first, and connect it on your account page. After that it works.',
  ],
  [
    'invite',
    'This invite is too old, was used already, or is for another team. Ask for a new one.',
  ],
  [
    'has_account',
    'You already have an account here. Sign in to it first, and then open the invite again.',
  ],
  ['company_login_needed', 'Your team allows only company login. Sign in with it below.'],
  ['taken', 'This account is already connected to somebody else here.'],
])

/**
 * Why signing in did not work, from an address such as `/sign-in?problem=expired`. Anyone can
 * make such a link, so what it says is never shown.
 */
export function problemIn(search: string): string | undefined {
  const code = new URLSearchParams(search).get('problem')
  if (code === null) return undefined
  return TEXTS.get(code) ?? 'Signing in did not work. Try again.'
}
