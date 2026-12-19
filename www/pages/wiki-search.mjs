const elementName = 'wiki-search-page'

import {goto} from '../system/core.mjs'
import api from '../system/api.mjs'

const template = document.createElement('template')
template.innerHTML = `
  <style>:host{display:block;padding:16px} #results{padding-left:20px}</style>
  <main><button id="back">Wiki index</button><h1>Wiki search</h1>
    <label>Search <input id="filter" type="search"></label>
    <button id="submit">Find</button><ul id="results"></ul>
  </main>
`

class Element extends HTMLElement {
  constructor(){
    super()
    this.attachShadow({mode:'open'}).append(template.content.cloneNode(true))
    this.shadowRoot.getElementById('back').addEventListener('click', () => goto('/wiki'))
    this.shadowRoot.getElementById('submit').addEventListener('click', () => this.search())
    this.shadowRoot.getElementById('filter').addEventListener('keydown', event => {
      if (event.key === 'Enter') this.search()
    })
  }

  async search(){
    const filter = this.shadowRoot.getElementById('filter').value
    const results = this.shadowRoot.getElementById('results')
    results.replaceChildren()
    try {
      const pages = await api.get(`wiki/search?filter=${encodeURIComponent(filter)}`)
      for (const page of pages) {
        const item = document.createElement('li')
        const link = document.createElement('a')
        link.href = `/wiki/${encodeURIComponent(page.id)}`
        link.textContent = page.title || page.id
        link.addEventListener('click', event => { event.preventDefault(); goto(link.href) })
        item.append(link)
        results.append(item)
      }
    } catch {
      results.textContent = 'Wiki search is unavailable.'
    }
  }
}

customElements.define(elementName, Element)
export {Element, elementName as name}
