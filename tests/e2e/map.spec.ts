import type { Page } from '@playwright/test'
import { expect, setUp, test } from './podnest.ts'

/** Calls the API as the person who is signed in on the page. */
async function call(page: Page, method: string, path: string, body?: object) {
  const answer = await page.evaluate(
    async ([method, path, body]) => {
      const answer = await fetch(`/api/v1${path}`, {
        method,
        headers: { 'content-type': 'application/json' },
        body,
      })
      return { ok: answer.ok, text: await answer.text() }
    },
    [method, path, body && JSON.stringify(body)] as const,
  )
  expect(answer.ok, answer.text).toBe(true)
  return JSON.parse(answer.text)
}

async function project(page: Page) {
  const me = await call(page, 'GET', '/me')
  const { id } = await call(page, 'POST', '/projects', { team_id: me.teams[0].id, name: 'Shop' })
  const { items } = await call(page, 'GET', `/environments?project_id=${id}`)
  const app = async (name: string, env: Record<string, string> = {}) => {
    const made = await call(page, 'POST', '/services', {
      environment_id: items[0].id,
      kind: 'app',
      name,
    })
    for (const [name, value] of Object.entries(env)) {
      await call(page, 'POST', `/services/${made.id}/env-vars`, { name, value })
    }
    return made.id as string
  }
  const database = async (name: string) => {
    const made = await call(page, 'POST', '/services', {
      environment_id: items[0].id,
      kind: 'database',
      name,
      database: { engine: 'postgres' },
    })
    return made.id as string
  }
  return { id: id as string, app, database }
}

test('the map shows who uses whom and opens the right screen', async ({ page, podnest }) => {
  await setUp(page, podnest)
  const { id, app, database } = await project(page)
  const web = await app('Web', { API_URL: 'http://token:hunter2@api:3000' })
  await app('Api', { DATABASE_URL: 'postgres://postgres:hunter2@shop-db:5432/postgres' })
  const db = await database('Shop DB')
  await app('Old page')

  await page.goto(`${podnest.url}/projects/${id}`)
  await page.getByRole('link', { name: 'Map', exact: true }).click()
  const map = page.getByRole('list', { name: 'Map of production' })
  await expect(map.getByRole('listitem')).toHaveCount(4)
  await expect(map.locator('xpath=..').locator('svg > path')).toHaveCount(2)
  const shown = map.getByRole('link', { name: 'Shop DB' })
  await expect(shown).toHaveAttribute('href', `/databases/${db}`)
  await expect(map.getByText('PostgreSQL database')).toBeVisible()

  await page.getByRole('button', { name: 'List' }).click()
  await expect(page.getByText('Uses Api through API_URL')).toBeVisible()
  await expect(page.getByText('Used by Api through DATABASE_URL')).toBeVisible()
  await expect(page.getByText('Used by Web through API_URL')).toBeVisible()
  expect(await page.content()).not.toContain('hunter2')

  await page.getByLabel('Find').fill('web')
  await expect(page.getByRole('link', { name: 'Old page' })).toBeHidden()
  await expect(page.getByRole('link', { name: 'Api', exact: true })).toBeVisible()

  await page.getByRole('button', { name: 'Map' }).click()
  await map.getByRole('link', { name: 'Web' }).focus()
  await page.keyboard.press('Enter')
  await expect(page).toHaveURL(`${podnest.url}/projects/${id}/apps/${web}`)
  await expect(page.getByRole('heading', { name: 'Web', level: 1 })).toBeVisible()
})

test('the map stays usable with 100 apps, and starts as a list on a phone', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const { id, app } = await project(page)
  await app('Api')
  for (let i = 1; i < 100; i++) await app(`App ${i}`, i <= 30 ? { API: 'http://api' } : {})

  await page.goto(`${podnest.url}/projects/${id}/map`)
  const map = page.getByRole('list', { name: 'Map of production' })
  await expect(map.getByRole('listitem')).toHaveCount(100)
  const wide = () =>
    page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth)
  expect(await wide()).toBe(false)
  const last = map.getByRole('link', { name: 'App 99', exact: true })
  await last.focus()
  await expect(last).toBeInViewport()
  await page.getByLabel('Find').fill('app 77')
  await expect(map.getByRole('listitem')).toHaveCount(1)

  await page.setViewportSize({ width: 390, height: 844 })
  await page.reload()
  await expect(page.getByRole('button', { name: 'List' })).toHaveAttribute('aria-pressed', 'true')
  await expect(page.getByRole('link', { name: /^App \d+$/ })).toHaveCount(99)
  expect(await wide()).toBe(false)
})
