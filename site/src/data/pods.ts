// The small apps that live on the website. Names, colors and shapes are the same as on the sign-in page of the dashboard.
export type Look = { color: string; w: number; h: number };
export const looks: Record<string, Look> = {
  shop: { color: 'green', w: 62, h: 60 },
  api: { color: 'white', w: 50, h: 76 },
  blog: { color: 'yellow', w: 62, h: 48 },
  website: { color: 'red', w: 54, h: 66 },
  worker: { color: 'blue', w: 48, h: 72 },
  docs: { color: 'red', w: 62, h: 52 },
  jobs: { color: 'green', w: 50, h: 66 },
  mail: { color: 'yellow', w: 58, h: 60 },
  chat: { color: 'violet', w: 56, h: 56 },
  photos: { color: 'orange', w: 56, h: 64 },
};
export const colors = ['green', 'yellow', 'red', 'blue', 'white', 'violet', 'orange'];

/** The same words always give the same row of pods. */
export function crowd(words: string, count: number) {
  const code = (i: number) => (words.charCodeAt(i % words.length) * (i + 7)) % 97;
  const start = [...words].reduce((sum, letter) => sum + letter.charCodeAt(0), 0) % colors.length;
  return Array.from({ length: count }, (_, i) => ({ color: colors[(start + i) % colors.length], h: 34 + ((code(i) * 13 + i * 31) % 60), w: 70 + (code(i + 3) % 28) }));
}
