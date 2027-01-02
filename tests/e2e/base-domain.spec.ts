import { expect, setUp, test } from './podnest.ts'

test('an environment gets a base domain on the settings of its project', async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest)
  const api = `${podnest.url}/api/v1`
  const get = async (path: string) => (await page.request.get(api + path)).json()
  const post = async (path: string, data: unknown) =>
    (await page.request.post(api + path, { data, headers: { Origin: podnest.url } })).json()
  const team_id = (await get('/me')).teams[0].id
  const project = await post('/projects', { team_id, name: 'Shop' })
  const settings = `${podnest.url}/projects/${project.id}/settings`
  await page.goto(settings)
  await expect(page.getByText('No domain can be used yet')).toBeVisible()

  // A domain becomes active only with real DNS, so these answers are stand-ins.
  const environment_id = (await get(`/environments?project_id=${project.id}`)).items[0].id
  const star = { domain_id: 'dom_1', host: 'dev.example.com' }
  let base: typeof star | null = null
  await page.route(`**/api/v1/projects/${project.id}/base-domain`, (route) =>
    route.fulfill({
      json: {
        project: null,
        environments: [{ environment_id, base }],
        choices: [{ ...star, server_id: 'srv_local' }],
      },
    }),
  )
  await page.route(`**/api/v1/environments/${environment_id}/base-domain`, (route) => {
    base = route.request().postDataJSON().domain_id === star.domain_id ? star : null
    return route.fulfill({ json: { id: environment_id, audit_event_id: 'aud_1' } })
  })
  await page.goto(settings)
  const choice = page.getByLabel('Base domain of production')
  await choice.selectOption('dev.example.com')
  await expect(page.getByText('https://my-app.dev.example.com')).toBeVisible()
  await expect(page.getByText('The base domain was changed.')).toBeVisible()
  await choice.selectOption('None')
  await expect(page.getByText('https://my-app.dev.example.com')).toBeHidden()
})
