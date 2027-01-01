import type { Locator } from '@playwright/test'
import { expect, openSettings, owner, setUp, test } from './podnest.ts'

test('the settings have their own menu, with a way back', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const main = page.getByRole('navigation', { name: 'Main' })
  await expect(main.getByRole('link', { name: 'Projects' })).toHaveAttribute('aria-current', 'page')
  await openSettings(page, 'Teams')
  await expect(page.getByRole('heading', { name: 'Teams', level: 1 })).toBeVisible()
  await expect(main).toBeHidden()
  await openSettings(page, 'General')
  await expect(page.getByRole('heading', { name: 'Settings', level: 1 })).toBeVisible()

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

test('the pods beside the sign-in hide from a password and react to the answer', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await page.context().clearCookies()
  await page.goto(`${podnest.url}/sign-in`)
  const cabinet = page.locator('[data-mood]')
  const password = page.getByLabel('Password', { exact: true })
  await expect(cabinet).toHaveAttribute('data-text', 'HELLO')

  await page.getByLabel('Email').fill('ada@example.com')
  await expect(cabinet).toHaveAttribute('data-mood', 'look')
  await password.fill('not the password')
  await expect(cabinet).toHaveAttribute('data-mood', 'hide')
  await expect(cabinet).toHaveAttribute('data-text', '**********')

  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await expect(cabinet).toHaveAttribute('data-text', 'TRY AGAIN')
  await expect(page.getByRole('alert')).toBeVisible()
  // Typing again closes the shutters again, and the display does not tell how much was typed.
  await password.fill('n')
  await expect(cabinet).toHaveAttribute('data-mood', 'hide')
  await expect(cabinet).toHaveAttribute('data-text', '**********')
})

test('the pods welcome someone before the next page opens', async ({ page, podnest }) => {
  await page.emulateMedia({ reducedMotion: 'no-preference' })
  await setUp(page, podnest)
  await page.context().clearCookies()
  await page.goto(`${podnest.url}/sign-in`)
  await page.getByLabel('Email').fill(owner.email)
  await page.getByLabel('Password', { exact: true }).fill(owner.password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await expect(page.locator('[data-mood]')).toHaveAttribute('data-text', 'WELCOME')
  await expect(page).toHaveURL(/\/projects$/)
})

test('the pods stand still for people who want less motion', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.context().clearCookies()
  const pods = () =>
    page
      .locator('[data-body]')
      .evaluateAll((all) => all.map((one) => one.getAttribute('style')).join())
  await page.goto(`${podnest.url}/sign-in`)
  const first = await pods()
  await expect.poll(pods).not.toBe(first)

  await page.emulateMedia({ reducedMotion: 'reduce' })
  await page.reload()
  await expect(page.getByLabel('Password', { exact: true })).toBeVisible()
  const still = await pods()
  await page.waitForTimeout(1000)
  expect(await pods()).toBe(still)
})

test('the sign-in page fits on a phone', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await page.context().clearCookies()
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto(`${podnest.url}/sign-in`)
  await expect(page.getByRole('button', { name: 'Sign in', exact: true })).toBeInViewport({
    ratio: 1,
  })
  const width = await page.evaluate(() => document.documentElement.scrollWidth)
  expect(width).toBe(390)
})

test('on a phone, the chosen tab is in view', async ({ page, podnest }) => {
  await setUp(page, podnest)
  await openSettings(page, 'Teams')
  await page.getByRole('main').getByRole('link', { name: 'Ada' }).first().click()
  await page.getByRole('main').getByRole('link', { name: 'Settings', exact: true }).click()
  await page.setViewportSize({ width: 390, height: 844 })
  await page.reload()
  const chosen = page.getByRole('main').getByRole('link', { name: 'Settings', exact: true })
  await expect(chosen).toHaveAttribute('aria-current', 'page')
  await expect(chosen).toBeInViewport({ ratio: 1 })

  // Also when the row gets narrower while the page is open, such as after turning the phone.
  await page.setViewportSize({ width: 1440, height: 900 })
  await expect(chosen).toBeInViewport({ ratio: 1 })
  await page.setViewportSize({ width: 390, height: 844 })
  await expect(chosen).toBeInViewport({ ratio: 1 })
})

test('a text field in use gets no line around it, and a button still does', async ({
  page,
  podnest,
}) => {
  const line = (of: Locator) =>
    of.evaluate(async (element) => {
      await Promise.all(element.getAnimations().map((one) => one.finished))
      const { borderColor, borderWidth, boxShadow, outlineStyle } = getComputedStyle(element)
      return { borderColor, borderWidth, boxShadow, outlineStyle }
    })
  /** By keyboard, as browsers show the outline of a button only then. */
  const expectNoLine = async (field: Locator) => {
    await expect(field).toBeVisible()
    await field.evaluate((element) => element.blur())
    const before = await line(field)
    await field.press('Shift')
    await expect(field).toBeFocused()
    expect(await line(field)).toEqual({ ...before, outlineStyle: 'none' })
  }
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/history`)
  await expectNoLine(page.getByRole('main').getByRole('searchbox').first())
  await page.goto(`${podnest.url}/import`)
  await expectNoLine(page.getByLabel('Address of Coolify'))
  await expectNoLine(page.getByLabel('Only these projects'))
  await page.goto(`${podnest.url}/servers/new`)
  await expectNoLine(page.getByLabel('Who can use it'))
  await page.context().clearCookies()
  await page.goto(`${podnest.url}/sign-in`)
  await expectNoLine(page.getByLabel('Email'))
  await expectNoLine(page.getByLabel('Password', { exact: true }))
  const button = page.getByRole('button', { name: 'Sign in', exact: true })
  await button.press('Shift')
  expect((await line(button)).outlineStyle).toBe('solid')
})

test('a closed window gives the keyboard back to the button that opened it', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await page.goto(`${podnest.url}/connections`)
  const opens = page.getByRole('button', { name: 'New connection' })
  for (const close of [
    () => page.keyboard.press('Escape'),
    () => page.getByRole('button', { name: 'Cancel' }).click(),
  ]) {
    await opens.press('Enter')
    await expect(page.getByRole('dialog', { name: 'New connection' })).toBeVisible()
    await close()
    await expect(page.getByRole('dialog')).toHaveCount(0)
    await expect(opens).toBeFocused()
  }
  // The search over all pages does the same.
  await page.keyboard.press('Control+k')
  await expect(page.getByRole('dialog')).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(opens).toBeFocused()
})
