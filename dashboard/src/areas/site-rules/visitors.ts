export type Kind = 'open' | 'password' | 'sign_in'
export type Shared = { access: Kind; username?: string | null } | null | undefined

/** What is chosen for a project or an environment. */
export function textOfChoice(chosen: Shared, isEnvironment: boolean, above?: Shared): string {
  if (!chosen && isEnvironment && above) return `As the project: ${inWords(above)}`
  return capital(inWords(chosen))
}

function inWords(shared: Shared): string {
  if (shared?.access === 'sign_in') return 'people who sign in to Podnest'
  if (shared?.access === 'password') return `people with the password of ${shared.username}`
  return 'everyone, unless an app says otherwise'
}

const capital = (text: string) => text.charAt(0).toUpperCase() + text.slice(1)

/** What an app gets from its environment or project. */
export function sharedInWords(
  shared: NonNullable<Shared>,
  isOfEnvironment: boolean,
  noun: string,
): string {
  const from = isOfEnvironment ? 'environment' : 'project'
  const what =
    shared.access === 'sign_in'
      ? 'asks all visitors to sign in to Podnest'
      : `asks all visitors for the password of ${shared.username}`
  const own = shared.access === 'password' ? ` A password of this ${noun} takes its place.` : ''
  return `The ${from} of this ${noun} ${what}.${own} Change that in the settings of the project.`
}
