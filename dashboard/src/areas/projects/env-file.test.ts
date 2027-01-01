import { expect, test } from 'vitest'
import { envLine, readEnvFile } from './env-file'

const vars = (text: string) => readEnvFile(text).vars.map(({ name, value }) => [name, value])

test('reads names and values', () => {
  expect(vars('A=1\nB_2 = two words \nexport C=3')).toEqual([
    ['A', '1'],
    ['B_2', 'two words'],
    ['C', '3'],
  ])
})

test('leaves out empty lines and comments', () => {
  expect(vars('\n# A=1\n  # note\nB=2 # why\nC=a#b\r\n')).toEqual([
    ['B', '2'],
    ['C', 'a#b'],
  ])
})

test('quotes keep spaces and #, and double quotes know \\n', () => {
  expect(vars(`A=" x # y "\nB='a\\nb'\nC="a\\nb\\"c\\\\"\nD="" # empty`)).toEqual([
    ['A', ' x # y '],
    ['B', 'a\\nb'],
    ['C', 'a\nb"c\\'],
    ['D', ''],
  ])
})

test('a # right after the = belongs to the value, and one after a space does not', () => {
  expect(vars('PASSWORD=#Secret1\nCOLOR=#ff0000 # red\nA=x #y\nB= # note\nC=\nD=  #note')).toEqual([
    ['PASSWORD', '#Secret1'],
    ['COLOR', '#ff0000'],
    ['A', 'x'],
    ['B', ''],
    ['C', ''],
    ['D', ''],
  ])
})

test('backticks are quotes too, and keep everything as it is', () => {
  expect(vars('A=`say "hi" # it\'s\\n`\nB=`x\ny` # two lines')).toEqual([
    ['A', 'say "hi" # it\'s\\n'],
    ['B', 'x\ny'],
  ])
})

test('a quoted value may have several lines, such as a key', () => {
  expect(vars('KEY="-----BEGIN-----\nabc=\n-----END-----"\nB=2')).toEqual([
    ['KEY', '-----BEGIN-----\nabc=\n-----END-----'],
    ['B', '2'],
  ])
})

test('a name may have dots and dashes, but not at the start', () => {
  expect(vars('discovery.type=single-node\nmy-app=1')).toEqual([
    ['discovery.type', 'single-node'],
    ['my-app', '1'],
  ])
  for (const line of ['.a=1', '-a=1']) expect(readEnvFile(line).problem).toContain('a name')
})

test('an equals sign belongs to the value', () => {
  expect(vars('URL=postgres://u:p@h/db?a=b')).toEqual([['URL', 'postgres://u:p@h/db?a=b']])
})

test('a name that is there twice has its last value', () => {
  expect(vars('A=1\nB=2\nA=3')).toEqual([
    ['A', '3'],
    ['B', '2'],
  ])
})

test('says which line it cannot read, and never repeats a value', () => {
  expect(readEnvFile('A=1\nsecret words').problem).toBe('Line 2 is not NAME=value.')
  expect(readEnvFile('2A=hush').problem).toBe(
    'Line 1: a name has only letters, digits, _, . and -, and starts with a letter or _.',
  )
  expect(readEnvFile('A=1\nB="hush').problem).toBe('Line 2: the quote is never closed.')
  for (const line of ['A="hu"sh', "A='hu'sh", 'A=`hu` sh']) {
    expect(readEnvFile(`B=1\n${line}`)).toEqual({
      vars: [],
      problem: 'Line 2: there is text after the closing quote.',
    })
  }
  expect(readEnvFile('A=1').problem).toBeUndefined()
})

test('writes a line that reads the same again', () => {
  for (const value of ['1', '', ' a b ', 'a#b #c', '"', `it's`, 'a\\nb', 'x\ny', '$HOME', '\t\r']) {
    expect(vars(envLine({ name: 'A', value }))).toEqual([['A', value]])
  }
})
