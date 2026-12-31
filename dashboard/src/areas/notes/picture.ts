export const PICTURES = ['image/png', 'image/jpeg', 'image/webp']

/** Twice the largest tile and a bit, so that it is sharp on every screen. */
const LONGEST = 128

/** Why this file cannot become an icon. The server checks what is sent again. */
export function pictureProblem(file: { type: string; size: number }): string | undefined {
  if (!PICTURES.includes(file.type)) return 'The icon must be a PNG, JPEG or WebP picture.'
  if (file.size > 10 * 1024 * 1024) return 'The picture is larger than 10 MB.'
  return undefined
}

/** The size of a picture that fits into an icon. */
export function fitted(width: number, height: number) {
  const scale = Math.min(1, LONGEST / Math.max(width, height))
  const side = (length: number) => Math.max(1, Math.round(length * scale))
  return { width: side(width), height: side(height) }
}

/**
 * Draws the picture again as a small PNG. So nothing else in the file leaves this computer, such as
 * where a photo was taken.
 */
export async function iconFrom(file: Blob): Promise<string> {
  const picture = await createImageBitmap(file)
  const canvas = document.createElement('canvas')
  Object.assign(canvas, fitted(picture.width, picture.height))
  const pen = canvas.getContext('2d')
  if (!pen) throw new Error('This browser cannot draw pictures.')
  pen.imageSmoothingQuality = 'high'
  pen.drawImage(picture, 0, 0, canvas.width, canvas.height)
  picture.close()
  return canvas.toDataURL('image/png')
}
