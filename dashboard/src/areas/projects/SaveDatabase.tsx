import type { AppSettings } from '../../api/schema'
import { Check } from '../../ui/fields'

/** A copy of the database for each new version, so that going back can bring the data back too. */
export function SaveDatabase({ settings }: { settings: Partial<AppSettings> }) {
  return (
    <Check
      label="Save the database before each new version"
      name="save_database"
      defaultChecked={settings.save_database ?? false}
      hint="Then you can go back to an earlier version together with its data. If the copy fails, the new version does not start. It needs a place for backups."
    />
  )
}
