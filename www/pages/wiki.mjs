const elementName = 'wiki-page'

import {state, goto} from '../system/core.mjs'
import {getUser, userPermissions} from '../system/user.mjs'
import api from '../system/api.mjs'
import {canonicalWikiPageId} from '../system/page-id.mjs'

const template = document.createElement('template')
template.innerHTML = `
  <style>
    :host{display:block;padding:16px}
    #pages,#revisions{padding-left:20px}
    #body{line-height:1.55;overflow-wrap:anywhere;white-space:pre-wrap}
    .actions{display:flex;gap:8px;align-items:center;margin-bottom:16px;flex-wrap:wrap}
    #editor{display:grid;gap:10px;max-width:900px}
    #editor[hidden],#new-page[hidden]{display:none}
    #editor input,#editor textarea{box-sizing:border-box;width:100%}
    #editor textarea{min-height:320px;resize:vertical}
    #tags{color:var(--muted-foreground,#666)}
  </style>
  <main>
    <div class="actions">
      <button id="index">Wiki index</button><button id="search">Search</button>
      <button id="edit" hidden>Edit</button><button id="delete" hidden>Delete</button>
    </div>
    <h1 id="title"></h1>
    <p id="status" role="status"></p>
    <form id="new-page" hidden>
      <label>New page title <input id="new-title" required maxlength="255"></label>
      <button type="submit">Create page</button>
    </form>
    <form id="editor" hidden>
      <label>Title <input id="edit-title" maxlength="255"></label>
      <label>Tags, separated by commas <input id="edit-tags"></label>
      <label>Page content <textarea id="edit-body"></textarea></label>
      <div class="actions"><button type="submit">Save</button><button id="cancel" type="button">Cancel</button></div>
    </form>
    <p id="tags"></p>
    <ul id="pages"></ul>
    <article id="body"></article>
    <h2 id="revision-heading" hidden>Revisions</h2><ul id="revisions"></ul>
  </main>
`

class Element extends HTMLElement {
  constructor(){
    super()
    this.attachShadow({mode:'open'}).append(template.content.cloneNode(true))
    this.shadowRoot.getElementById('index').addEventListener('click', () => goto('/wiki'))
    this.shadowRoot.getElementById('search').addEventListener('click', () => goto('/wiki-search'))
    this.shadowRoot.getElementById('edit').addEventListener('click', () => this.beginEdit())
    this.shadowRoot.getElementById('cancel').addEventListener('click', () => this.cancelEdit())
    this.shadowRoot.getElementById('new-page').addEventListener('submit', event => {
      event.preventDefault()
      this.createPage()
    })
    this.shadowRoot.getElementById('editor').addEventListener('submit', event => {
      event.preventDefault()
      this.savePage()
    })
    this.shadowRoot.getElementById('delete').addEventListener('click', () => this.deletePage())
  }

  async connectedCallback(){ await this.refresh() }

  async refresh(){
    const path = state().path || location.pathname
    const match = /^\/wiki\/([a-zA-Z0-9-]+)$/.exec(path)
    const title = this.shadowRoot.getElementById('title')
    const status = this.shadowRoot.getElementById('status')
    const pages = this.shadowRoot.getElementById('pages')
    const body = this.shadowRoot.getElementById('body')
    const newPage = this.shadowRoot.getElementById('new-page')
    const editor = this.shadowRoot.getElementById('editor')
    const revisions = this.shadowRoot.getElementById('revisions')
    const revisionHeading = this.shadowRoot.getElementById('revision-heading')
    const [permissions, currentUser] = await Promise.all([
      userPermissions().catch(() => []),
      getUser().catch(() => null)
    ])
    this.canEdit = permissions.includes('wiki.edit') || permissions.includes('admin')
    this.canCreate = this.canEdit && (permissions.includes('wiki.create') || permissions.includes('admin'))
    pages.replaceChildren()
    body.replaceChildren()
    body.hidden = false
    revisions.replaceChildren()
    newPage.hidden = true
    editor.hidden = true
    this.shadowRoot.getElementById('edit').hidden = true
    this.shadowRoot.getElementById('delete').hidden = true
    this.shadowRoot.getElementById('tags').textContent = ''
    revisionHeading.hidden = true
    try {
      if (!match) {
        title.textContent = 'Wiki'
        const records = await api.get('wiki')
        if (currentUser?.id && currentUser.id !== 'guest') {
          const item = document.createElement('li')
          const link = document.createElement('a')
          link.href = `/wiki/index-private-${encodeURIComponent(currentUser.id)}`
          link.textContent = 'My private wiki'
          link.addEventListener('click', event => { event.preventDefault(); goto(link.href) })
          item.append(link)
          pages.append(item)
        }
        for (const record of records) {
          const item = document.createElement('li')
          const link = document.createElement('a')
          link.href = `/wiki/${encodeURIComponent(record.id)}`
          link.textContent = record.title || record.id
          link.addEventListener('click', event => { event.preventDefault(); goto(link.href) })
          item.append(link)
          pages.append(item)
        }
        status.textContent = records.length ? '' : 'No readable Wiki pages.'
        newPage.hidden = !this.canCreate
        return
      }
      const revision = state().query?.revision
      const query = revision ? `?revision=${encodeURIComponent(revision)}` : ''
      const pageId = canonicalWikiPageId(match[1], currentUser?.id)
      const page = await api.get(`wiki/${encodeURIComponent(pageId)}${query}`)
      this.currentPage = page
      this.currentId = pageId
      title.textContent = page.title || page.id
      status.textContent = page.exists ? '' : 'This Wiki page does not exist yet.'
      this.shadowRoot.getElementById('edit').hidden = !this.canModifyPage(page) || !!page.revisionId
      this.shadowRoot.getElementById('delete').hidden = !(
        this.canEdit && page.exists && page.rights?.includes('w') && !page.revisionId
      )
      this.shadowRoot.getElementById('tags').textContent = (page.tags || []).join(', ')
      // The API constructs html only through its escaping renderer.
      body.innerHTML = page.html || ''
      for (const revisionEntry of page.revisions || []) {
        const item = document.createElement('li')
        const link = document.createElement('a')
        link.href = `/wiki/${encodeURIComponent(page.id)}?revision=${encodeURIComponent(revisionEntry.id)}`
        link.textContent = `${revisionEntry.modified || 'Earlier version'}${revisionEntry.author?.name ? ` — ${revisionEntry.author.name}` : ''}`
        link.addEventListener('click', event => { event.preventDefault(); goto(link.href) })
        item.append(link)
        revisions.append(item)
      }
      revisionHeading.hidden = revisions.childElementCount === 0
      if (state().query?.edit === 'true') this.beginEdit()
    } catch {
      status.textContent = 'Wiki data is unavailable or access was denied.'
    }
  }

  beginEdit(){
    const page = this.currentPage
    if (!this.canModifyPage(page) || page.revisionId) return
    this.shadowRoot.getElementById('editor').hidden = false
    this.shadowRoot.getElementById('body').hidden = true
    this.shadowRoot.getElementById('edit').hidden = true
    this.shadowRoot.getElementById('edit-title').value = page.title || ''
    this.shadowRoot.getElementById('edit-tags').value = (page.tags || []).join(', ')
    this.shadowRoot.getElementById('edit-body').value = page.body || ''
  }

  cancelEdit(){
    this.shadowRoot.getElementById('editor').hidden = true
    this.shadowRoot.getElementById('body').hidden = false
    this.shadowRoot.getElementById('edit').hidden = !(
      this.canModifyPage(this.currentPage) && !this.currentPage?.revisionId
    )
  }

  canModifyPage(page){
    return !!page && page.rights?.includes('w') &&
      (page.exists ? this.canEdit : this.canCreate)
  }

  async createPage(){
    const title = this.shadowRoot.getElementById('new-title').value.trim()
    if (!title || !this.canCreate) return
    try {
      const id = await api.post('wiki/generate-id', {id: title, ensureNew: true})
      goto(`/wiki/${encodeURIComponent(id)}?edit=true`)
    } catch (error) {
      this.shadowRoot.getElementById('status').textContent = String(error)
    }
  }

  async savePage(){
    if (!this.canModifyPage(this.currentPage) || this.currentPage.revisionId) return
    const title = this.shadowRoot.getElementById('edit-title').value.trim()
    const tags = this.shadowRoot.getElementById('edit-tags').value
      .split(',').map(tag => tag.trim()).filter(Boolean)
    const body = this.shadowRoot.getElementById('edit-body').value
    try {
      await api.patch(`wiki/${encodeURIComponent(this.currentId)}`, {title, tags, body})
      goto(`/wiki/${encodeURIComponent(this.currentId)}`)
    } catch (error) {
      this.shadowRoot.getElementById('status').textContent = String(error)
    }
  }

  async deletePage(){
    if (!this.currentPage?.exists || !this.canEdit || !this.currentPage.rights?.includes('w')) return
    try {
      await api.del(`wiki/${encodeURIComponent(this.currentId)}`)
      goto('/wiki')
    } catch (error) {
      this.shadowRoot.getElementById('status').textContent = String(error)
    }
  }
}

customElements.define(elementName, Element)
export {Element, elementName as name}
