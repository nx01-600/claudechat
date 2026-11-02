import { expect, test } from 'bun:test'
import { chunk, isAllowed, parseVerdict, sessionName } from './lib'

test('chunk keeps short text whole and splits long text on newlines', () => {
  expect(chunk('hola', 10, 'newline')).toEqual(['hola'])
  const parts = chunk('aaaa\nbbbb\ncccc', 10, 'newline')
  expect(parts.join('\n')).toBe('aaaa\nbbbb\ncccc')
  expect(parts.every((p) => p.length <= 10)).toBe(true)
})

test('sessionName uses folder name, sanitized, with override', () => {
  expect(sessionName('C:\\Users\\nicol\\proyectos\\ClaudeChat')).toBe('claudechat')
  expect(sessionName('/home/x/Mi Proyecto!')).toBe('mi-proyecto')
  expect(sessionName('C:\\x\\y', 'Okun Web')).toBe('okun-web')
})

test('isAllowed only accepts the owner in the session room', () => {
  const s = { name: 'a', roomId: '!r:matrix.org' }
  expect(isAllowed('@me:matrix.org', '!r:matrix.org', '@me:matrix.org', s)).toBe(true)
  expect(isAllowed('@other:matrix.org', '!r:matrix.org', '@me:matrix.org', s)).toBe(false)
  expect(isAllowed('@me:matrix.org', '!other:matrix.org', '@me:matrix.org', s)).toBe(false)
  expect(isAllowed('@me:matrix.org', '!r:matrix.org', '@me:matrix.org', { name: 'a' })).toBe(false)
})

test('parseVerdict reads allow and deny answers', () => {
  expect(parseVerdict('y abcde')).toEqual({ behavior: 'allow', requestId: 'abcde' })
  expect(parseVerdict('Sí ABCDE')).toEqual({ behavior: 'allow', requestId: 'abcde' })
  expect(parseVerdict('no abcde')).toEqual({ behavior: 'deny', requestId: 'abcde' })
  expect(parseVerdict('y abcdl')).toBeNull() // "l" is never used in request ids
  expect(parseVerdict('hola')).toBeNull()
})
