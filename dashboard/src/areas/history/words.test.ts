import { expect, test } from 'vitest'
import { actionInWords, changes, exact } from './words'

test('actions are said in words', () => {
  expect(actionInWords('projects.rename')).toBe('Project renamed')
  expect(actionInWords('env_vars.create')).toBe('Env var created')
  expect(actionInWords('api_keys.delete_own')).toBe('API key deleted')
  expect(actionInWords('settings.change')).toBe('Settings changed')
  expect(actionInWords('sso.update')).toBe('Company login changed')
  expect(actionInWords('deploys.create_all')).toBe(
    'Deploy created for everything in an environment',
  )
  expect(actionInWords('deploys.rollback')).toBe('Deploy rolled back')
})

test('what did not happen is never said as done', () => {
  expect(actionInWords('projects.delete.refused')).toBe('Refused: project deleted')
  expect(actionInWords('projects.delete.waiting')).toBe('Waits for approval: project deleted')
})

test('an action that is not known here still says something', () => {
  expect(actionInWords('robots.dance_slowly')).toBe('Robot: dance slowly')
  expect(actionInWords('start')).toBe('Start')
})

test('only what is different is a change', () => {
  const before = { name: 'Web', port: 80, tags: ['a'] }
  expect(changes(before, { name: 'Web', port: 8080, tags: ['a'] })).toEqual([
    { name: 'port', before: '80', after: '8080' },
  ])
  expect(changes(null, { name: 'Web', port: null })).toEqual([{ name: 'name', after: 'Web' }])
  expect(changes({ name: 'Web' }, null)).toEqual([{ name: 'name', before: 'Web' }])
  expect(changes(undefined, undefined)).toEqual([])
})

test('nested values are compared one by one', () => {
  const before = { settings: { port: 80, replicas: 1 } }
  const after = { settings: { port: 80, replicas: 2 } }
  expect(changes(before, after)).toEqual([{ name: 'settings.replicas', before: '1', after: '2' }])
})

test('a value that is no object is shown too', () => {
  expect(changes('a', 'b')).toEqual([{ name: '', before: 'a', after: 'b' }])
})

test('characters that nobody can see are named', () => {
  expect(exact('plain text')).toEqual([{ text: 'plain text', hidden: false }])
  expect(exact('a\nb')).toEqual([
    { text: 'a', hidden: false },
    { text: '↵', hidden: true, breaks: true },
    { text: 'b', hidden: false },
  ])
  // Turns the direction of text around, so that a name reads as another one.
  expect(exact('shop\u202Egpj')).toEqual([
    { text: 'shop', hidden: false },
    { text: 'U+202E', hidden: true },
    { text: 'gpj', hidden: false },
  ])
  const invisible = ['\u0000', '\t', '\u00A0', '\u200B', '\u2028', '\u3164', '\uFE0F', '\u{E0041}']
  for (const one of invisible)
    expect(exact(one)[0]?.hidden, one.codePointAt(0)?.toString(16)).toBe(true)
  expect(exact('Zürich 店 👍').length).toBe(1)
  // Spaces at an end change a value, and nobody sees them.
  expect(exact(' a ')).toEqual([
    { text: '␠', hidden: true },
    { text: 'a', hidden: false },
    { text: '␠', hidden: true },
  ])
})
