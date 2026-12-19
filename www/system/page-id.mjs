export function canonicalWikiPageId(pathId, userId) {
  if (pathId === 'index-private' && userId && userId !== 'guest') {
    return `index-private-${userId}`
  }
  return pathId
}
