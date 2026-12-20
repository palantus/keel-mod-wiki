import assert from 'node:assert/strict'
import test from 'node:test'

import {
  canCreateWikiDocument,
  createWikiDocument,
  renderWikiDocuments,
} from '../www/system/documents-rendering.mjs'

class FakeElement {
  constructor(tagName) {
    this.tagName = tagName
    this.children = []
    this.textContent = ''
    this.listeners = new Map()
  }

  set href(value) {
    this._href = this.tagName === 'a' ? new URL(value, 'https://example.test/').href : value
  }

  get href() { return this._href }

  append(...children) { this.children.push(...children) }
  replaceChildren(...children) { this.children = children }
  addEventListener(name, listener) { this.listeners.set(name, listener) }
}

const fakeDocument = {
  createElement(tagName) { return new FakeElement(tagName) },
}

test('groups readable documents by owner and sorts titles case-insensitively', () => {
  const mine = new FakeElement('section')
  const shared = new FakeElement('section')
  const pages = [
    { id: 'shared-z', title: 'zebra', mine: false },
    { id: 'mine-beta', title: 'Beta', mine: true, author: { id: 'current-user' } },
    { id: 'mine-alpha', title: 'alpha', mine: true },
  ]

  renderWikiDocuments(mine, shared, pages, 'current-user', fakeDocument, () => {})

  assert.deepEqual(mine.children.map((item) => item.children[0].textContent), ['alpha', 'Beta'])
  assert.deepEqual(shared.children.map((item) => item.children[0].textContent), ['zebra'])
  assert.equal(mine.children[0].children[0].href, 'https://example.test/wiki/mine-alpha')
  assert.equal(mine.children[1].children[0].title, 'Last modified by you at Unknown time')
})

test('document titles and metadata remain text instead of parsed markup', () => {
  const mine = new FakeElement('section')
  const shared = new FakeElement('section')
  const hostileTitle = '<img src=x onerror=run()>'

  renderWikiDocuments(mine, shared, [{
    id: 'safe-id',
    title: hostileTitle,
    mine: false,
    owner: { id: 'owner' },
    author: { id: 'author' },
    modified: '2026-03-04T05:06:07.890Z',
  }], 'current-user', fakeDocument, () => {})

  const link = shared.children[0].children[0]
  assert.equal(link.textContent, hostileTitle)
  assert.equal(link.title, 'Owned by owner and last modified by author at 2026-03-04 05:06')
  assert.deepEqual(link.children, [])
})

test('encodes document route segments and navigates to the matching page', () => {
  const mine = new FakeElement('section')
  const shared = new FakeElement('section')
  const destinations = []
  const id = 'a /?b#c'

  renderWikiDocuments(mine, shared, [{ id, title: 'Encoded', mine: true }], 'user', fakeDocument,
    (path) => destinations.push(path))

  assert.equal(mine.children[0].children[0].href,
    `https://example.test/wiki/${encodeURIComponent(id)}`)
  mine.children[0].children[0].listeners.get('click')({ preventDefault() {} })
  assert.deepEqual(destinations, [`/wiki/${encodeURIComponent(id)}`])
})

test('creates a private doc-tagged page before navigating to it', async () => {
  const calls = []
  const destinations = []
  const api = {
    async post(path, body) {
      calls.push({ method: 'post', path, body })
      return 'new-document'
    },
    async patch(path, body) {
      calls.push({ method: 'patch', path, body })
    },
  }

  const id = await createWikiDocument('  Planning Notes  ', api, (path) => destinations.push(path))

  assert.equal(id, 'new-document')
  assert.deepEqual(calls, [
    { method: 'post', path: 'wiki/generate-id', body: { id: 'Planning Notes', ensureNew: true } },
    {
      method: 'patch',
      path: 'wiki/new-document',
      body: { title: 'Planning Notes', access: 'private', tags: ['doc'] },
    },
  ])
  assert.deepEqual(destinations, ['/wiki/new-document'])
})

test('does not navigate when document initialization fails', async () => {
  const destinations = []
  const api = {
    async post() { return 'new-document' },
    async patch() { throw new Error('write rejected') },
  }

  await assert.rejects(createWikiDocument('Notes', api, (path) => destinations.push(path)))
  assert.deepEqual(destinations, [])
})

test('requires edit and create permissions for document creation', () => {
  assert.equal(canCreateWikiDocument(['wiki.create']), false)
  assert.equal(canCreateWikiDocument(['wiki.edit']), false)
  assert.equal(canCreateWikiDocument(['wiki.edit', 'wiki.create']), true)
  assert.equal(canCreateWikiDocument(['admin']), true)
})
