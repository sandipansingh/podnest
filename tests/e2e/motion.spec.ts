import { expect, setUp, test } from './podnest.ts'

// Other browsers may be tested with less motion, and this is about the motion.
test.use({ contextOptions: { reducedMotion: 'no-preference' } })

/** Remembers the name of every movement that starts, also of one that is over quickly. */
const watch = () => {
  const names: string[] = []
  Object.assign(window, { names })
  document.addEventListener('animationstart', (event) => names.push(event.animationName))
  const animate = Element.prototype.animate
  Element.prototype.animate = function (...how) {
    names.push('slide')
    return animate.apply(this, how)
  }
}
const seen = '[...new Set(window.names.splice(0))]'

test('windows, pages and the menu move softly', async ({ page, podnest }) => {
  await page.addInitScript(watch)
  await setUp(page, podnest)
  await page.evaluate(seen)
  await page.getByRole('button', { name: 'New project' }).first().click()
  await expect(page.getByRole('dialog')).toBeVisible()
  await expect.poll(() => page.evaluate(seen)).toContain('window')
  await page.keyboard.press('Escape')
  await page.getByRole('navigation', { name: 'Main' }).getByRole('link', { name: 'Servers' }).click()
  await expect(page.getByRole('heading', { name: 'Servers', level: 1 })).toBeVisible()
  const names = await page.evaluate(seen)
  expect(names).toContain('slide')
  expect(names).toContain('appear')
})

test('nothing moves for someone who asked for less motion', async ({ page, podnest }) => {
  await page.emulateMedia({ reducedMotion: 'reduce' })
  await page.addInitScript(watch)
  await setUp(page, podnest)
  await page.getByRole('button', { name: 'New project' }).first().click()
  await expect(page.getByRole('dialog')).toBeVisible()
  await page.keyboard.press('Escape')
  await page.getByRole('navigation', { name: 'Main' }).getByRole('link', { name: 'Servers' }).click()
  await expect(page.getByRole('heading', { name: 'Servers', level: 1 })).toBeVisible()
  expect(await page.evaluate(seen)).toEqual([])
})
