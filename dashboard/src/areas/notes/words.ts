const MOST = 2000

/** How many characters still fit. */
export const left = (text: string) => MOST - [...text.replaceAll('\r\n', '\n').trim()].length

/** Whether it would push the rest of the page down. */
export const isLong = (text: string) => text.length > 280 || text.split('\n').length > 3
