import type { Service } from '../../api/schema'

type Kind = Pick<Service, 'kind'>

/** What a person calls it, for the tabs that apps, Compose projects and one-click services share. */
export const nounOf = ({ kind }: Kind) =>
  kind === 'compose' ? 'project' : kind === 'template' ? 'service' : 'app'

/** Whether several containers can run in it, each with a name of its own. */
export const hasParts = ({ kind }: { kind?: string }) => kind === 'compose' || kind === 'template'

/** What replaces its containers, and with them every file outside of its volumes. */
export const nextOf = ({ kind }: Kind) => (kind === 'template' ? 'update' : 'deploy')
