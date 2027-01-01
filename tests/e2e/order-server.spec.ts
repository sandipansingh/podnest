import type { Page } from '@playwright/test'
import { expect, needsOneOf, setUp, test } from './podnest.ts'

const choices = {
  locations: [
    { id: 'fsn', name: 'Falkenstein' },
    { id: 'ash', name: 'Ashburn' },
  ],
  images: [{ id: 'ubuntu', name: 'Ubuntu 24.04' }],
  sizes: [
    {
      id: 'big',
      name: 'CX33',
      cpus: 4,
      memory_mb: 8192,
      disk_gb: 80,
      arm: false,
      offers: [{ location: 'fsn', monthly_price: '6.49 EUR' }],
    },
    {
      id: 'small',
      name: 'CX23',
      cpus: 2,
      memory_mb: 4096,
      disk_gb: 40,
      arm: false,
      offers: [
        { location: 'fsn', monthly_price: '3.79 EUR' },
        { location: 'ash', monthly_price: null },
      ],
    },
  ],
}

/** A real account in Podnest, with a stand-in for what the cloud host rents out. */
async function startOrder(page: Page) {
  await page.route('**/servers-to-rent', (route) => route.fulfill({ json: choices }))
  await page.goto(new URL('/servers/order', page.url()).href)
  await page.getByLabel('Provider').selectOption('cloud/hetzner')
  await page.getByLabel(/token/i).fill('not a real token')
  await page.getByRole('button', { name: 'Save connection' }).click()
  await expect(page.getByLabel('Account', { exact: true })).toBeVisible()
  await page.getByLabel('Name', { exact: true }).fill('Berlin')
}

/** The body of every request that really orders something. */
function orders(page: Page) {
  const sent: Record<string, unknown>[] = []
  page.on('request', (request) => {
    if (request.url().endsWith('/servers/create-in-cloud')) sent.push(request.postDataJSON())
  })
  return sent
}

test('a server is ordered once, after its price was shown', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await needsOneOf(page, podnest, ['rent_server'])
  const sent = orders(page)
  await startOrder(page)

  const sizes = page.getByRole('radio')
  await expect(sizes).toHaveCount(2)
  await expect(page.getByRole('row').nth(1)).toHaveText(
    'CX232 CPUs, 4 GB memory, 40 GB disk24 GB40 GB3.79 EUR',
  )
  await expect(page.getByRole('button', { name: 'Continue' })).toBeDisabled()
  await page.getByRole('row').nth(1).click()
  await expect(sizes.first()).toBeChecked()
  const order = page.getByRole('region', { name: 'Your order' })
  await expect(order.getByText('3.79 EUR a month, without tax')).toBeVisible()
  await page.getByRole('button', { name: 'Continue' }).click()

  const question = page.getByRole('dialog', {
    name: 'Order the server Berlin?',
  })
  await expect(question.getByText('3.79 EUR a month, without tax', { exact: true })).toBeVisible()
  await expect(question.getByText(/This costs money/)).toBeVisible()
  expect(sent).toHaveLength(0)
  await question.getByRole('button', { name: 'Cancel' }).click()
  expect(sent).toHaveLength(0)

  await page.getByRole('button', { name: 'Continue' }).click()
  await question.getByRole('button', { name: 'Order and pay' }).dblclick()
  await expect(page.getByRole('heading', { name: 'Berlin', level: 1 })).toBeVisible()
  expect(sent).toHaveLength(1)
  expect(sent[0]).toMatchObject({
    size: 'small',
    location: 'fsn',
    monthly_price: '3.79 EUR',
  })
  // Only `web` runs in this test, so the order is never sent to the cloud host.
  await expect(page.getByText('Will be sent in a moment')).toBeVisible()
  await expect(page.getByText('Let Podnest sign in')).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Give back' })).toHaveCount(0)
})

test('if the answer gets lost, trying again never orders a second server', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await needsOneOf(page, podnest, ['rent_server'])
  const sent = orders(page)
  await startOrder(page)
  await page.getByRole('radio').first().check()
  await page.getByRole('button', { name: 'Continue' }).click()

  // The server gets the order, but its answer never arrives.
  await page.route('**/servers/create-in-cloud', async (route) => {
    await route.fetch()
    await route.abort()
  })
  await page.getByRole('button', { name: 'Order and pay' }).click()
  await expect(page.getByText(/The order may have arrived/)).toBeVisible()
  await page.unroute('**/servers/create-in-cloud')

  // Another name, so that only the key can stop the second one.
  await page.getByLabel('Name', { exact: true }).fill('Munich')
  await page.getByRole('button', { name: 'Continue' }).click()
  await page.getByRole('button', { name: 'Order and pay' }).click()
  await expect(page.getByText(/This order was sent already/)).toBeVisible()
  expect(sent).toHaveLength(2)
  expect(sent[1]?.order_key).toBe(sent[0]?.order_key)
  await page.getByRole('link', { name: 'Look in the list of servers' }).click()
  await expect(page.getByRole('link', { name: /Berlin/ })).toBeVisible()
  await expect(page.getByRole('link', { name: /Munich/ })).toHaveCount(0)
})

test('a price that is not known is said clearly', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await needsOneOf(page, podnest, ['rent_server'])
  await startOrder(page)
  await page.getByLabel('Place').selectOption('Ashburn')
  await expect(page.getByRole('radio')).toHaveCount(1)
  await page.getByRole('radio').check()
  await page.getByRole('button', { name: 'Continue' }).click()
  await expect(
    page.getByRole('dialog').getByText(/Price not known. Look it up at the cloud host/),
  ).toBeVisible()
})
