import type { Service } from '../../api/schema'

/** What a person calls it, for the tabs that apps and Compose projects share. */
export const nounOf = ({ kind }: Pick<Service, 'kind'>) => (kind === 'compose' ? 'project' : 'app')
