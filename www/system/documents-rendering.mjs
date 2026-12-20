export function renderWikiDocuments(myDocuments, sharedDocuments, pages, currentUserId, document, navigate) {
  const mine = []
  const shared = []
  for (const page of pages) {
    const destination = page.mine ? mine : shared
    destination.push(page)
  }
  const byTitle = (left, right) => {
    const leftTitle = String(left.title || left.id || '').toLowerCase()
    const rightTitle = String(right.title || right.id || '').toLowerCase()
    return leftTitle < rightTitle ? -1 : leftTitle > rightTitle ? 1 : 0
  }
  renderSection(myDocuments, mine.sort(byTitle), currentUserId, document, navigate)
  renderSection(sharedDocuments, shared.sort(byTitle), currentUserId, document, navigate)
}

export async function createWikiDocument(title, apiClient, navigate) {
  const cleanTitle = String(title).trim()
  if (!cleanTitle) return null
  const id = await apiClient.post('wiki/generate-id', { id: cleanTitle, ensureNew: true })
  await apiClient.patch(`wiki/${encodeURIComponent(id)}`, {
    title: cleanTitle,
    access: 'private',
    tags: ['doc'],
  })
  navigate(`/wiki/${encodeURIComponent(id)}`)
  return id
}

export function canCreateWikiDocument(permissions) {
  return permissions.includes('admin')
    || (permissions.includes('wiki.edit') && permissions.includes('wiki.create'))
}

function renderSection(container, pages, currentUserId, document, navigate) {
  const items = pages.map((page) => {
    const item = document.createElement('div')
    item.className = 'doc-container'
    const link = document.createElement('a')
    const pageId = String(page.id || '')
    const pagePath = `/wiki/${encodeURIComponent(pageId)}`
    link.href = pagePath
    link.textContent = String(page.title || pageId)
    link.title = documentTitle(page, currentUserId)
    link.addEventListener('click', (event) => {
      event.preventDefault()
      navigate(pagePath)
    })
    item.append(link)
    return item
  })
  container.replaceChildren(...items)
}

function documentTitle(page, currentUserId) {
  const modified = typeof page.modified === 'string'
    ? page.modified.replace('T', ' ').slice(0, 16)
    : ''
  const date = modified || 'Unknown time'
  if (page.mine) {
    const author = page.author?.id === currentUserId ? 'you' : page.author?.id || 'Unknown'
    return `Last modified by ${author} at ${date}`
  }
  const owner = page.owner?.id || 'Unknown'
  const author = page.author?.id || 'Unknown'
  return `Owned by ${owner} and last modified by ${author} at ${date}`
}
