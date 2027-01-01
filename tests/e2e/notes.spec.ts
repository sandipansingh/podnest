import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

const call = (page: Page, method: string, path: string, body?: object) =>
  page.evaluate(
    async ([method, path, body]) => {
      const answer = await fetch(`/api/v1${path}`, {
        method,
        headers: { 'content-type': 'application/json' },
        ...(body && { body: JSON.stringify(body) }),
      })
      if (!answer.ok) throw new Error(`${method} ${path}: ${await answer.text()}`)
      return answer.json()
    },
    [method, path, body] as const,
  )

test('a person writes a note and gives an app its own icon', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const me = await call(page, 'GET', '/me')
  const project = await call(page, 'POST', '/projects', { team_id: me.teams[0].id, name: 'Shop' })
  const environments = await call(page, 'GET', `/environments?project_id=${project.id}`)
  const app = await call(page, 'POST', '/services', {
    environment_id: environments.items[0].id,
    kind: 'app',
    name: 'my-shop',
  })
  const home = `${new URL(page.url()).origin}/projects/${project.id}/apps/${app.id}`
  await page.goto(`${home}/settings`)

  const html = 'Ask Dana <img src=x onerror="document.title=\'broken\'"> first.'
  const settings = page.getByRole('region', { name: 'Note and icon' })
  await settings.getByRole('textbox', { name: 'Note' }).fill(html)
  await settings.getByRole('button', { name: 'Save note' }).click()
  const note = page.getByRole('region', { name: 'Note', exact: true })
  await expect(note).toContainText(html)
  await expect(note.locator('img')).toHaveCount(0)

  // It stands on the first page too, where it can be changed and undone.
  await page.goto(home)
  await note.getByRole('button', { name: 'Edit note' }).click()
  const window = page.getByRole('dialog')
  await window.getByRole('textbox', { name: 'Note' }).fill('a'.repeat(2001))
  await expect(window).toContainText('1 too many')
  await expect(window.getByRole('button', { name: 'Save note' })).toBeDisabled()
  await window.getByRole('textbox', { name: 'Note' }).fill('1\n2\n3\n4')
  await window.getByRole('button', { name: 'Save note' }).click()
  await expect(window).toHaveCount(0)
  await note.getByRole('button', { name: 'Show all' }).click()
  await expect(note.getByRole('button', { name: 'Show less' })).toBeVisible()
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(note).toContainText(html)

  await page.goto(`${home}/settings`)
  const file = settings.locator('input[type=file]')
  const svg = '<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>'
  await file.setInputFiles({ name: 'a.svg', mimeType: 'image/svg+xml', buffer: Buffer.from(svg) })
  await expect(settings.getByRole('alert')).toContainText('PNG, JPEG or WebP')
  await file.setInputFiles({ name: 'a.png', mimeType: 'image/png', buffer: Buffer.from(svg) })
  await expect(settings.getByRole('alert')).toContainText('could not be read')

  // A large picture, drawn here, arrives as a small one.
  const jpeg = await page.evaluate(() => {
    const canvas = document.createElement('canvas')
    canvas.width = 1600
    canvas.height = 800
    canvas.getContext('2d')!.fillRect(0, 0, 1600, 800)
    return canvas.toDataURL('image/jpeg').split(',')[1]!
  })
  const buffer = Buffer.from(jpeg, 'base64')
  await file.setInputFiles({ name: 'photo.jpg', mimeType: 'image/jpeg', buffer })
  const icon = settings.locator('img')
  await expect(icon).toHaveJSProperty('naturalWidth', 128)
  await expect(icon).toHaveJSProperty('naturalHeight', 64)
  await page.goto(`${home.split('/apps/')[0]}`)
  await expect(page.locator(`img[src*="${app.id}/icon"]`).first()).toBeVisible()

  // Opened by itself, it is still only a picture.
  const [{ address }] = (await call(page, 'GET', '/icons')).items
  const answer = await page.request.get(new URL(address, home).href)
  expect(answer.headers()['content-type']).toBe('image/png')
  expect(answer.headers()['content-security-policy']).toContain('sandbox')

  await page.goto(`${home}/settings`)
  await settings.getByRole('button', { name: 'Remove icon' }).click()
  await expect(icon).toHaveCount(0)
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(icon).toBeVisible()
})
