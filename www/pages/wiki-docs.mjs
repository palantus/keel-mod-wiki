const elementName = 'wiki-docs-page'

import { goto } from '../system/core.mjs'
import api from '../system/api.mjs'
import { getUser, userPermissions } from '../system/user.mjs'
import {
  canCreateWikiDocument,
  createWikiDocument,
  renderWikiDocuments,
} from '../system/documents-rendering.mjs'

const template = document.createElement('template')
template.innerHTML = `
  <style>
    :host { display: block; padding: 16px; }
    .actions { display: flex; gap: 8px; align-items: center; margin-bottom: 16px; }
    .doc-container { margin-bottom: 3px; }
    #new-document[hidden] { display: none; }
    #new-document { display: flex; gap: 8px; margin-bottom: 16px; }
    #new-title { min-width: 16rem; }
  </style>
  <main>
    <div class="actions">
      <button id="new-button" type="button" hidden>New document</button>
      <button id="search-button" type="button">Search</button>
    </div>
    <form id="new-document" hidden>
      <label for="new-title">Title</label>
      <input id="new-title" name="title" required maxlength="512">
      <button type="submit">Create</button>
    </form>
    <p id="status" role="status"></p>
    <h2>My documents:</h2>
    <section id="private" aria-label="My documents"></section>
    <h2>Shared with me:</h2>
    <section id="shared" aria-label="Shared with me"></section>
    <p>Add the tag “doc” to a Wiki page to show it in this list.</p>
  </main>
`

class Element extends HTMLElement {
  constructor() {
    super()
    this.attachShadow({ mode: 'open' }).append(template.content.cloneNode(true))
    this.shadowRoot.getElementById('search-button').addEventListener('click', () => goto('/wiki-search'))
    this.shadowRoot.getElementById('new-button').addEventListener('click', () => {
      const form = this.shadowRoot.getElementById('new-document')
      form.hidden = !form.hidden
      if (!form.hidden) this.shadowRoot.getElementById('new-title').focus()
    })
    this.shadowRoot.getElementById('new-document').addEventListener('submit', (event) => {
      event.preventDefault()
      void this.createDocument()
    })
  }

  connectedCallback() {
    void this.refreshData()
  }

  async refreshData() {
    const status = this.shadowRoot.getElementById('status')
    const newButton = this.shadowRoot.getElementById('new-button')
    try {
      const [permissions, user, pages] = await Promise.all([
        userPermissions(),
        getUser(),
        api.get(`wiki/search?filter=${encodeURIComponent('tag:doc')}`),
      ])
      this.canCreate = canCreateWikiDocument(permissions)
      newButton.hidden = !this.canCreate
      renderWikiDocuments(
        this.shadowRoot.getElementById('private'),
        this.shadowRoot.getElementById('shared'),
        pages,
        user?.id,
        document,
        goto,
      )
      status.textContent = ''
    } catch {
      status.textContent = 'Wiki documents are unavailable or access was denied.'
    }
  }

  async createDocument() {
    const title = this.shadowRoot.getElementById('new-title').value.trim()
    if (!title || !this.canCreate) return
    try {
      await createWikiDocument(title, api, goto)
    } catch {
      this.shadowRoot.getElementById('status').textContent = 'Could not create the Wiki document.'
    }
  }
}

customElements.define(elementName, Element)
export { Element, elementName as name }
