/** The image with this version instead of the one it has. A port is not a version. */
export function withVersion(image: string, tag: string): string {
  const name = image.trim().split('@')[0]!
  const colon = name.indexOf(':', name.lastIndexOf('/') + 1)
  return `${colon < 0 ? name : name.slice(0, colon)}:${tag}`
}
