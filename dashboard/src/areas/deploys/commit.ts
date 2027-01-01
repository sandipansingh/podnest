import type { Service } from '../../api/schema'

/** Files from a computer, an image and a pasted file have none. */
export const hasCommits = ({ source }: Pick<Service, 'source'>) =>
  source?.kind === 'git' || source?.kind === 'github'

/** Git servers only give out a commit by its full ID. With spaces around it, as people paste it. */
export const FULL_ID = String.raw`\s*([0-9a-fA-F]{40}|[0-9a-fA-F]{64})\s*`
