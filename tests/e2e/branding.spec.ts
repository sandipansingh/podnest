import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

// One white dot.
const dot = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg==',
  'base64',
)

const save = (page: Page) => page.getByRole('button', { name: 'Save look' })

const token = (page: Page, name: string) =>
  page.evaluate(
    (name) => getComputedStyle(document.documentElement).getPropertyValue(name).trim(),
    name,
  )

test('the own name, logo and colors show everywhere, also before signing in', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await page.getByRole('link', { name: 'Settings', exact: true }).click()
  await expect(page).toHaveTitle('Settings · Podnest')
  await expect(save(page)).toBeDisabled()

  await page.getByLabel('Name', { exact: true }).fill('Acme Cloud')
  await page.getByLabel('Buttons', { exact: true }).fill('#ffcc00')
  await page
    .getByLabel('Logo', { exact: true })
    .setInputFiles({ name: 'logo.png', mimeType: 'image/png', buffer: dot })
  await expect(page.getByRole('img', { name: 'Your logo' })).toBeVisible()
  await save(page).click()

  await expect(page).toHaveTitle('Settings · Acme Cloud')
  await expect(page.getByRole('link', { name: 'Acme Cloud' }).getByRole('img')).toBeVisible()
  expect(await token(page, '--button')).toBe('#ffcc00')

  await page.getByRole('button', { name: 'Sign out' }).click()
  await expect(page).toHaveTitle('Sign in · Acme Cloud')
  await page.reload()
  const logo = page.getByRole('img', { name: 'Acme Cloud' })
  await expect(logo).toBeVisible()
  expect(await logo.evaluate((image: HTMLImageElement) => image.naturalWidth)).toBe(1)
  expect(await token(page, '--button')).toBe('#ffcc00')
})

test('a changed look can be taken back', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/settings`)
  await page.getByLabel('Name', { exact: true }).fill('Acme')
  await save(page).click()
  await expect(page).toHaveTitle('Settings · Acme')
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(page).toHaveTitle('Settings · Podnest')
  await expect(page.getByLabel('Name', { exact: true })).toHaveValue('')

  await page.getByLabel('Buttons', { exact: true }).fill('#222222')
  await expect(page.getByText('Buttons will be hard to see on the black page.')).toBeVisible()
  await save(page).click()
  await expect.poll(() => token(page, '--button')).toBe('#222222')
  await page.getByRole('button', { name: 'Use Podnest’s own look' }).click()
  await save(page).click()
  await expect.poll(() => token(page, '--button')).toMatch(/^#fff(fff)?$/)
})
