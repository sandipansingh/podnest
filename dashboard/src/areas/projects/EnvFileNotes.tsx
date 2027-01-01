import { readEnvFile } from './env-file'

/** Says what `${NAME}` in the text of a `.env` file becomes. It shows names, never a value. */
export function EnvFileNotes({ text }: { text: string }) {
  if (!text.includes('${')) return null
  const { filled, missing } = readEnvFile(text)
  if (filled.length + missing.length === 0) return null
  return (
    <div aria-live="polite" className="flex flex-col gap-1 wrap-anywhere text-muted">
      {filled.length > 0 && <p>Filled in from the other lines: {filled.join(', ')}.</p>}
      {missing.length > 0 && (
        <p>
          Not in this text, so it stays as written:{' '}
          {missing.map((name) => `\${${name}}`).join(', ')}.
        </p>
      )}
    </div>
  )
}
