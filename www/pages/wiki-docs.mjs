const elementName = 'wiki-docs-page'

import {goto, setPageTitle, stylesheets} from "../system/core.mjs"
import api from "../system/api.mjs"
import "../components/field-ref.mjs"
import {on, off} from "../system/events.mjs"
import {userPermissions} from "../system/user.mjs"
import "../components/action-bar.mjs"
import "../components/action-bar-item.mjs"
import "../components/action-bar-menu.mjs"
import { showDialog } from "../components/dialog.mjs"
import {getUser} from "../system/user.mjs"

export let stateColors = {error: "red", timeout: "red", done: "green", ready: "blue", hold: "blue", running: "green"}

const template = document.createElement('template');
template.innerHTML = `
  <style>
    :host { display: block; }
    #container {
      position: relative;
      padding: 16px 20px 24px;
    }
    .document-section + .document-section { margin-top: 24px; }
    .section-header {
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 12px;
      margin-bottom: 10px;
      padding-bottom: 8px;
      border-bottom: 1px solid var(--border-subtle);
    }
    .section-header h2 {
      margin: 0;
      font-size: 1.05rem;
      font-weight: 600;
      letter-spacing: -0.01em;
    }
    .section-count {
      color: var(--text-secondary);
      font-size: 0.78rem;
      white-space: nowrap;
    }
    .doc-list { display: grid; gap: 8px; }
    div.doc-container {
      margin-bottom: 0;
      padding: 10px 12px;
      border: 1px solid var(--border-subtle);
      border-radius: var(--radius-sm);
      background: var(--surface);
      transition: background 140ms ease, border-color 140ms ease;
    }
    div.doc-container:hover {
      border-color: rgba(255, 255, 255, 0.18);
      background: var(--surface-hover);
    }
    field-ref { display: block; font-weight: 550; }
    .doc-meta {
      margin-top: 3px;
      color: var(--text-secondary);
      font-size: 0.78rem;
      line-height: 1.35;
    }
    .empty-state {
      margin: 0;
      padding: 12px;
      border: 1px dashed var(--border-subtle);
      border-radius: var(--radius-sm);
      color: var(--text-secondary);
    }
    @media (max-width: 640px) {
      #container { padding: 12px; }
    }
  </style>

  <action-bar id="action-bar" class="hidden">
      <action-bar-item id="new-btn">New document</action-bar-item>
      <action-bar-item id="search-btn">Search</action-bar-item>
      <action-bar-item id="options-menu">
        <action-bar-menu label="Help">
          <p>Add the tag "doc" to any shared wiki page, to make it appear in shared documents. If you add it to a private wiki page, it will appear among your documents.</p>
        </action-bar-menu>
      </action-bar-item>
  </action-bar>
  <div id="container">
    <section class="document-section">
      <div class="section-header">
        <h2>Mine</h2>
        <span class="section-count" id="private-count"></span>
      </div>
      <div class="doc-list" id="private"></div>
    </section>
    <section class="document-section">
      <div class="section-header">
        <h2>Shared with me</h2>
        <span class="section-count" id="shared-count"></span>
      </div>
      <div class="doc-list" id="shared"></div>
    </section>
  </div>

  <dialog-component title="New document" id="new-dialog">
    <field-component label="Title"><input id="new-title"></input></field-component>
  </dialog-component>
`;

class Element extends HTMLElement {
  constructor() {
    super();

    this.attachShadow({ mode: 'open' })
        .adoptedStyleSheets = [stylesheets.global, stylesheets.searchresults];
    this.shadowRoot.appendChild(template.content.cloneNode(true));

    this.refreshData = this.refreshData.bind(this);
    this.newClicked = this.newClicked.bind(this)

    this.shadowRoot.getElementById("new-btn").addEventListener("click", this.newClicked)
    this.shadowRoot.getElementById("search-btn").addEventListener("click", () => goto("/wiki-search"))

    userPermissions().then(permissions => {
      this.shadowRoot.getElementById("action-bar").classList.toggle("hidden", !permissions.includes("wiki.create"))
    })
  }

  async refreshData(){
    let me = await getUser();
    let results = await api.get(`wiki/search?filter=tag:doc`)
    const byTitle = (a, b) => String(a.title || a.id || "").toLowerCase()
      .localeCompare(String(b.title || b.id || "").toLowerCase())
    const privateDocuments = results.filter(p => p.mine).sort(byTitle)
    const sharedDocuments = results.filter(p => !p.mine).sort(byTitle)

    const renderGroup = (targetId, countId, documents, emptyMessage, describe) => {
      const target = this.shadowRoot.getElementById(targetId)
      target.innerHTML = documents.length ? documents.map(p => {
        const details = describe(p)
        return `
      <div class="doc-container">
        <field-ref ref="/wiki/${p.id}" title="${details}">${p.title || p.id}</field-ref>
        <div class="doc-meta">${details}</div>
      </div>
    `
      }).join("") : `<p class="empty-state">${emptyMessage}</p>`
      this.shadowRoot.getElementById(countId).textContent =
        `${documents.length} document${documents.length === 1 ? "" : "s"}`
    }

    renderGroup("private", "private-count", privateDocuments, "No documents yet.", p => {
      const author = p.author?.id == me.id ? "you" : p.author?.name || "Unknown"
      const modified = p.modified?.replace("T", " ").substring(0, 16) || "Unknown"
      return `Last modified by ${author} at ${modified}`
    })
    renderGroup("shared", "shared-count", sharedDocuments, "Nothing shared with you yet.", p => {
      const owner = p.owner?.name || "Unknown"
      const author = p.author?.name || "Unknown"
      const modified = p.modified?.replace("T", " ").substring(0, 16) || "Unknown"
      return `Owned by ${owner} · Last modified by ${author} at ${modified}`
    })
  }

  newClicked(){
    let dialog = this.shadowRoot.querySelector("#new-dialog")

    showDialog(dialog, {
      show: () => this.shadowRoot.querySelector("#new-title").focus(),
      ok: async (val) => {
        let id = await api.post("wiki/generate-id", {id: val.title, ensureNew: true})
        await api.patch(`wiki/${id}`, {id, ...val, access: "private", tags: ["doc"]})
        goto(`/wiki/${id}`)
      },
      validate: (val) => 
          !val.title ? "Please fill out title"
        : true,
      values: () => {return {
        title: this.shadowRoot.getElementById("new-title").value
      }},
      close: () => {
        this.shadowRoot.querySelectorAll("field-component input").forEach(e => e.value = '')
      }
    })
  }

  connectedCallback() {
    setPageTitle("Documents")
    on("changed-page", elementName, this.refreshData)
  }

  disconnectedCallback() {
    off("changed-page", elementName)
  }
}

window.customElements.define(elementName, Element);
export {Element, elementName as name}