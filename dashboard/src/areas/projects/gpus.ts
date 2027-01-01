/** More than any server has. The same as in the action. */
export const MOST = 16

type Part = { text: string; href?: string }

/** Podnest names NVIDIA's guide when something is missing. Text of Docker can stand there too. */
export function withLinks(text: string): Part[] {
  return text
    .split(/(https:\/\/docs\.nvidia\.com\/\S+)/)
    .filter(Boolean)
    .map((part) => ({
      text: part,
      ...(part.startsWith('https://docs.nvidia.com/') && { href: part }),
    }))
}
