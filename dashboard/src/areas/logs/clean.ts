import type { LogLine } from '../../api/schema'

// Colors, cursor moves, window titles and links that programs write for a terminal.
const COMMANDS = new RegExp(
  [
    String.raw`\u001B\[[0-?]*[ -/]*[@-~]`,
    String.raw`\u001B\][^\u0007\u001B]*(?:\u0007|\u001B\\)`,
    String.raw`\u001B[ -/]*[0-~]`,
  ].join('|'),
  'g',
)
const BREAKS = /[\r\n\u2028\u2029]+/g
// All but the tab, and characters that turn the direction of the text around.
const HIDDEN = new RegExp(
  String.raw`[\u0000-\u0008\u000B-\u001F\u007F-\u009F\u202A-\u202E\u2066-\u2069]`,
  'g',
)

/** Makes one plain line of what an app wrote, so that nothing in it can hide or move text. */
export const clean = (text: string) =>
  text.replace(COMMANDS, '').replace(BREAKS, ' ').replace(HIDDEN, '')

/** The lines as a text file. */
export const forFile = (lines: LogLine[]) =>
  lines
    .map(
      ({ at_ms, source, stream, text }) =>
        `${new Date(at_ms).toISOString()} ${source} ${stream} ${clean(text)}\n`,
    )
    .join('')
