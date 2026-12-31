import { expect, openSettings, setUp, test } from './podnest.ts'

test('the settings have their own menu, with a way back', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const main = page.getByRole('navigation', { name: 'Main' })
  await expect(main.getByRole('link', { name: 'Projects' })).toHaveAttribute('aria-current', 'page')
  await openSettings(page, 'Teams')
  await expect(page.getByRole('heading', { name: 'Teams', level: 1 })).toBeVisible()
  await expect(main).toBeHidden()

  await page.getByRole('link', { name: 'Back to dashboard' }).click()
  await expect(main).toBeVisible()
  await expect(page.getByRole('navigation', { name: 'Settings' })).toBeHidden()
})

test('on a phone, the menu opens with a button and closes after a choice', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await page.setViewportSize({ width: 390, height: 844 })
  const servers = page
    .getByRole('navigation', { name: 'Main' })
    .getByRole('link', { name: 'Servers' })
  await expect(servers).toBeHidden()
  await page.getByRole('button', { name: 'Menu' }).click()
  await servers.click()
  await expect(page.getByRole('heading', { name: 'Servers', level: 1 })).toBeVisible()
  await expect(servers).toBeHidden()
})

test('the drawing beside the sign-in stands still for people who want less motion', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await page.context().clearCookies()
  const moving = () => page.evaluate(() => document.getAnimations().length)
  await page.goto(`${podnest.url}/sign-in`)
  await expect(page.getByRole('heading', { name: 'Sign in' })).toBeVisible()
  expect(await moving()).toBeGreaterThan(0)

  await page.emulateMedia({ reducedMotion: 'reduce' })
  await expect.poll(moving).toBe(0)

  await page.emulateMedia({ reducedMotion: 'no-preference' })
  await page.setViewportSize({ width: 390, height: 844 })
  await expect.poll(moving).toBe(0)
  await expect(page.getByLabel('Password')).toBeInViewport()
})
