import type { Locator, Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

test.use({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true })

/** Everything a phone opens its keyboard or its list of choices for, with the size of its text. */
const fields = (page: Page) =>
  page
    .locator(
      'input:not([type=checkbox], [type=radio], [type=range], [type=color], [type=file], [hidden]), select, textarea',
    )
    .evaluateAll((all) =>
      all.map((field) => ({
        field: field.getAttribute('aria-label') ?? field.getAttribute('name') ?? field.id,
        size: Number.parseFloat(getComputedStyle(field).fontSize),
      })),
    )

async function expectNoZoom(page: Page) {
  await expect.poll(async () => (await fields(page)).length, page.url()).toBeGreaterThan(0)
  const small = (await fields(page)).filter(({ size }) => size < 16)
  expect(small, `${page.url()} has fields that make an iPhone zoom in`).toEqual([])
}

test('no field makes a phone zoom in, and people can still zoom', async ({ page, podnest }) => {
  await page.goto(`${podnest.url}/setup?token=${podnest.token}`)
  await expectNoZoom(page)
  const viewport = await page.locator('meta[name=viewport]').getAttribute('content')
  expect(viewport).not.toMatch(/maximum-scale|user-scalable/)

  await setUp(page, podnest)
  await page.goto(`${podnest.url}/projects/new`)
  await expectNoZoom(page)
  await page.getByLabel('Name', { exact: true }).fill('Shop')
  await page.getByRole('button', { name: 'Create project' }).click()
  await expect(page.getByRole('heading', { name: 'Shop', level: 1 })).toBeVisible()
  const project = new URL(page.url()).pathname

  for (const path of [
    `${project}/new-app`,
    '/databases/new',
    '/servers/new',
    '/assistant',
    '/history',
    '/settings',
    '/import',
  ]) {
    await page.goto(podnest.url + path)
    await expectNoZoom(page)
    const width = await page.evaluate(() => document.documentElement.scrollWidth)
    expect(width, `${path} is wider than the phone`).toBe(390)
  }

  await page.context().clearCookies()
  await page.goto(`${podnest.url}/sign-in`)
  await expectNoZoom(page)
})

test('the cabinet above the sign-in form is whole at its lower edge', async ({ page, podnest }) => {
  // Firefox hangs when its size changes before there is a page.
  await page.goto(`${podnest.url}/sign-in`)
  await expect(page.locator('.cabinet')).toBeVisible()
  for (const width of [390, 820]) {
    await page.setViewportSize({ width, height: 844 })
    await page.goto(`${podnest.url}/sign-in`)
    const { cabinet, place, logo } = await page.locator('.cabinet').evaluate((element) => ({
      cabinet: element.getBoundingClientRect().bottom,
      place: element.parentElement!.getBoundingClientRect().bottom,
      logo: document.querySelector('.signed-out img')!.getBoundingClientRect().top,
    }))
    expect(cabinet).toBeLessThan(place)
    expect(place).toBeLessThan(logo)
  }
})

test('before signing in, the name, the title and the links stand in the middle', async ({
  page,
  podnest,
}) => {
  /** How far the middle of these is from the middle of the phone. Of a text, only its letters count. */
  const off = (what: Locator) =>
    what.evaluate((element) => {
      const range = document.createRange()
      if (element instanceof HTMLImageElement) range.selectNode(element)
      else range.selectNodeContents(element)
      const { left, right } = range.getBoundingClientRect()
      return Math.round(Math.abs((left + right) / 2 - window.innerWidth / 2))
    })
  const expectCentered = async (title: string) => {
    const heading = page.getByRole('heading', { name: title, level: 1 })
    await expect(heading).toBeVisible()
    for (const part of [page.getByAltText('Podnest'), heading, page.getByRole('contentinfo')])
      expect(await off(part)).toBeLessThanOrEqual(1)
  }
  await page.goto(`${podnest.url}/setup?token=${podnest.token}`)
  await expectCentered('Set up Podnest')
  expect(await off(page.getByText('Create the first account.'))).toBeLessThanOrEqual(1)
  await setUp(page, podnest)
  await page.context().clearCookies()
  await page.goto(`${podnest.url}/sign-in`)
  await expectCentered('Sign in')
  await page.goto(`${podnest.url}/invite?token=too-old`)
  await expectCentered('Join a team')
})

test('on the narrowest phones, every word of the sign-in page fits in its place', async ({
  browserName,
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  await page.context().clearCookies()
  for (const width of [320, 360, 390]) {
    await page.setViewportSize({ width, height: 640 })
    await page.goto(`${podnest.url}/sign-in`)
    // The longest name that the free place shows. It moves in after a moment.
    await expect(page.getByText('new app')).toBeAttached()
    const wrong = await page.locator('main button, .cabinet-tag').evaluateAll((all) =>
      all.flatMap((element) => {
        const range = document.createRange()
        range.selectNodeContents(element)
        const [words, box] = [range.getBoundingClientRect(), element.getBoundingClientRect()]
        const shows = box.width > 0
        const over = words.left < box.left + 1 || words.right > box.right - 1
        const lines = words.height > 24
        return shows && (over || lines) ? [element.textContent] : []
      }),
    )
    expect(wrong, `at ${width} wide`).toEqual([])
    // Playwright's WebKit has no passkeys, so there is only one button. Safari has them.
    if (browserName === 'webkit') continue
    const button = page.getByRole('button', { name: 'Use company login' })
    const buttonWidth = await button.evaluate((element) => element.getBoundingClientRect().width)
    // Most phones show the two side by side. Only the narrow ones put them below each other.
    expect(buttonWidth < width / 2, `side by side at ${width} wide`).toBe(width === 390)
  }
})

test('the dashboard can be installed as an app', async ({ page, podnest }) => {
  await page.goto(`${podnest.url}/sign-in`)
  const browser = await page.context().newCDPSession(page)
  const { url, errors, data } = await browser.send('Page.getAppManifest')
  expect(new URL(url).pathname).toBe('/manifest.webmanifest')
  expect(errors).toEqual([])
  const manifest = JSON.parse(data!) as { icons: { src: string; sizes: string }[] }
  for (const { src, sizes } of manifest.icons) {
    const size = await page.evaluate(async (src) => {
      const icon = new Image()
      icon.src = src
      await icon.decode()
      return `${icon.naturalWidth}x${icon.naturalHeight}`
    }, src)
    expect(size, src).toBe(sizes)
  }
  // What Chrome itself misses before it offers "Install".
  const { installabilityErrors } = await browser.send('Page.getInstallabilityErrors')
  expect(installabilityErrors.map(({ errorId }) => errorId)).toEqual([])
})
