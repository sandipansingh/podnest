import { expect, setUp, test } from './podnest.ts'

test('"Stop all" closes the menu and says if there is nothing to stop', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const project = await page.evaluate(async () => {
    const call = async (path: string, body?: object) => {
      const headers = { 'content-type': 'application/json' }
      const ask = body && { method: 'POST', headers, body: JSON.stringify(body) }
      return (await fetch(`/api/v1${path}`, ask)).json()
    }
    const me = await call('/me')
    const { id } = await call('/projects', { team_id: me.teams[0].id, name: 'Shop' })
    const { items } = await call(`/environments?project_id=${id}`)
    for (const name of ['Web', 'API']) {
      const source = { kind: 'image', repo: 'nginx' }
      await call('/services', { environment_id: items[0].id, kind: 'app', name, source })
    }
    return id as string
  })
  await page.goto(`${podnest.url}/projects/${project}`)

  const more = page.getByRole('button', { name: 'More' })
  await more.click()
  await page.getByRole('button', { name: 'Stop all' }).click()
  const ask = page.getByRole('dialog', { name: 'Stop all in production?' })
  await expect(ask).toContainText('Nothing runs here that can be stopped.')
  await expect(ask.getByRole('button', { name: 'Try again' })).toBeHidden()
  await expect(ask.getByRole('button', { name: 'Stop all' })).toBeDisabled()
  await expect(more).toHaveAttribute('aria-expanded', 'false')

  await ask.getByRole('button', { name: 'Cancel' }).click()
  await expect(ask).toBeHidden()
  await expect(page.getByRole('button', { name: 'Start all' })).toBeHidden()
  await expect(more).toBeFocused()
})
