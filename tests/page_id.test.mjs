import assert from 'node:assert/strict'
import test from 'node:test'

import { canonicalWikiPageId } from '../www/system/page-id.mjs'

test('maps the legacy personal-index alias to the signed-in user page', () => {
  assert.equal(canonicalWikiPageId('index-private', 'ahk'), 'index-private-ahk')
})

test('leaves non-alias and guest page IDs unchanged', () => {
  assert.equal(canonicalWikiPageId('index-public', 'ahk'), 'index-public')
  assert.equal(canonicalWikiPageId('index-private', 'guest'), 'index-private')
  assert.equal(canonicalWikiPageId('index-private', null), 'index-private')
})
