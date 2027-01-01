/** The addresses in a text, one on each line or with commas between them. */
export const linesOf = (text: string) => text.split(/[\s,]+/).filter(Boolean)
