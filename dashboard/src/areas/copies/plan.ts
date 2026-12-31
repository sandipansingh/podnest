import type { Environment, PodnestFile, Project } from '../../api/schema'
import type { Place } from '../../api/access'

/** What a person should know first, from the answer to a look first (`?plan=true`). */
export const warningsOf = (answer: unknown) =>
  (answer as { change?: { warnings: string[] } } | undefined)?.change?.warnings ?? []

/** The environments of a team where something can go, such as `Shop / staging`. */
export function placesFor(
  team_id: string,
  projects: Pick<Project, 'id' | 'name' | 'team_id'>[],
  environments: Environment[],
  allowed: (place: Place) => boolean,
) {
  return projects
    .filter((project) => project.team_id === team_id)
    .toSorted((a, b) => a.name.localeCompare(b.name))
    .flatMap((project) =>
      environments
        .filter((one) => one.project_id === project.id && one.kind !== 'preview')
        .filter((one) => allowed({ team_id, project_id: project.id, environment_id: one.id }))
        .map((one) => ({
          id: one.id,
          project_id: project.id,
          label: `${project.name} / ${one.name}`,
        })),
    )
}

/** Reads a file of `GET /projects/{id}/export`. The server checks what is in it. */
export function readFile(text: string): PodnestFile {
  try {
    const file: PodnestFile | null = JSON.parse(text)
    if (typeof file?.podnest === 'number' && Array.isArray(file.environments)) return file
  } catch {
    // Not even JSON, so the same as any other file.
  }
  throw new Error('This is not a project that Podnest exported.')
}

/** The name of a project as a folder or the start of a file name. */
export function plainName(project: string) {
  const name = project
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-|-$/g, '')
  return name || 'project'
}
