import { Link } from '@tanstack/react-router'
import { newDatabaseWith } from './words'

/** What to do when the data of a database would be lost with its container. */
export function MoveData({ version }: { version?: string | null }) {
  return (
    <section
      aria-label="Move the data of this database"
      className="flex flex-col gap-2 rounded-md bg-failed-bg px-4 py-3"
    >
      <h2 className="font-medium text-failed">Move the data of this database</h2>
      <p>
        {version
          ? 'Its data is not in its volume, because its image keeps it in another folder than the version that is set. Nothing is lost yet, and Podnest leaves it as it is. But a new container would be empty'
          : 'Podnest cannot tell whether its data is in its volume, because its image does not say enough about it. Nothing is lost yet, and Podnest leaves it as it is. But a new container could be empty'}
        , so Podnest refuses changes to it.
      </p>
      <ol className="list-decimal pl-5">
        <li>Make a backup of it now, on the tab Backups.</li>
        <li>
          <Link to="/databases" className="underline">
            Create a new database
          </Link>{' '}
          {newDatabaseWith(version)}. Then restore the backup into it, with “Restore into another
          service” in the menu of the backup.
        </li>
        <li>Connect your apps to the new database, and delete this one when they work.</li>
      </ol>
      <p>
        Until then, do not go back to preview 7 of Podnest or an older one. They would replace the
        container, and the data could be lost.
      </p>
    </section>
  )
}
