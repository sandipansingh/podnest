import type { ProviderField } from '../../api/schema'

/** A field that is filled in, as the API gives it. A secret one has no value. */
export type SavedField = { name: string; secret: boolean; value?: string | null }

/** What is in the form, by the ID of the field. */
export type Values = Record<string, string>

export function newSettings(fields: ProviderField[], values: Values): Values {
  const filled = fields.filter((field) => values[field.id]?.trim())
  return Object.fromEntries(filled.map((field) => [field.id, values[field.id] ?? '']))
}

/** Only what changes. `null` empties a field. `removed` are the saved secrets to forget. */
export function changedSettings(
  fields: ProviderField[],
  saved: SavedField[],
  values: Values,
  removed: string[],
): Record<string, string | null> | undefined {
  const changes: Record<string, string | null> = {}
  for (const field of fields) {
    const value = values[field.id]?.trim() ? (values[field.id] ?? '') : ''
    if (field.secret) {
      if (removed.includes(field.id)) changes[field.id] = null
      else if (value) changes[field.id] = value
    } else if (value !== savedValue(saved, field.id)) {
      changes[field.id] = value || null
    }
  }
  return Object.keys(changes).length > 0 ? changes : undefined
}

export const savedValue = (saved: SavedField[], id: string) =>
  saved.find((field) => field.name === id)?.value ?? ''

export const isSaved = (saved: SavedField[], id: string) => saved.some((field) => field.name === id)

/**
 * A saved secret stays when it is left empty. But after another field changed it must be filled in
 * again, so that nobody can send a saved password to their own server.
 */
export function mustFill(
  field: ProviderField,
  fields: ProviderField[],
  saved: SavedField[],
  values: Values,
  removed: string[],
): boolean {
  if (!field.secret || !isSaved(saved, field.id)) return field.required
  if (removed.includes(field.id)) return false
  const open = fields.filter((other) => !other.secret)
  return changedSettings(open, saved, values, []) !== undefined
}
