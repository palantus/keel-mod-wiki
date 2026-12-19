const elementName = 'wiki-setup-page'
const template = document.createElement('template')
template.innerHTML = `<main style="padding:16px"><h1>Wiki setup</h1><p>There are no Wiki-wide settings to configure.</p></main>`
class Element extends HTMLElement {
  constructor(){ super(); this.attachShadow({mode:'open'}).append(template.content.cloneNode(true)) }
}
customElements.define(elementName, Element)
export {Element, elementName as name}
