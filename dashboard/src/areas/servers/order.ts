import type { CloudChoices, CloudServerSize } from '../../api/schema'

/** One size that can be ordered at a location, with its price there. */
export type Offer = { size: CloudServerSize; price: string | null }

/** What can be ordered at a location, the cheapest first and those without a price last. */
export function offersAt(choices: CloudChoices, location: string): Offer[] {
  const amount = ({ price }: Offer) => (price === null ? Infinity : Number.parseFloat(price))
  return choices.sizes
    .flatMap((size): Offer[] => {
      const offer = size.offers.find((one) => one.location === location)
      return offer ? [{ size, price: offer.monthly_price ?? null }] : []
    })
    .toSorted((a, b) => {
      const [first, second] = [amount(a), amount(b)]
      return first === second ? a.size.name.localeCompare(b.size.name) : first - second
    })
}

/** The price exactly as the cloud host tells it. */
export const priceOf = (price: string | null | undefined) =>
  price ? `${price} a month, without tax` : 'Price not known. Look it up at the cloud host.'

export const memoryOf = ({ memory_mb }: CloudServerSize) =>
  memory_mb < 1000 ? `${memory_mb} MB` : `${Math.round(memory_mb / 102.4) / 10} GB`

export function describeSize(size: CloudServerSize): string {
  const { cpus, disk_gb, arm } = size
  const parts = [
    `${cpus} CPU${cpus === 1 ? '' : 's'}`,
    `${memoryOf(size)} memory`,
    `${disk_gb} GB disk`,
  ]
  return [...parts, ...(arm ? ['ARM'] : [])].join(', ')
}

/**
 * Marks one order, so that the server never buys twice for it. `crypto.randomUUID` does not exist
 * on pages without HTTPS, where a new install starts.
 */
export function newOrderKey(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(16))
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('')
}

export function orderWord(order: string): string {
  const words: Record<string, string> = {
    waiting: 'Will be sent in a moment',
    sent: 'Sent, but nobody knows yet whether it worked. Look in your account at the cloud host.',
    dropped: 'Nothing was ordered, so you do not pay for it',
    placed: 'Ordered',
  }
  return words[order] ?? order
}
