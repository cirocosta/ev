/** Stable row identity and its top relative to the feed viewport. */
export type Bookmark = { readonly id: string; readonly offset: number }

export function readBookmark(view: HTMLElement): Bookmark | null {
  const list = view.querySelector('ol.timeline')
  if (!list) return null
  const viewport = view.getBoundingClientRect()
  const rows = list.children
  // Ordered, nonoverlapping timeline rows. Avoid a full per-scroll DOM scan.
  let first = 0, end = rows.length
  while (first < end) {
    const at = (first + end) >>> 1
    if (rows[at].getBoundingClientRect().bottom <= viewport.top) first = at + 1
    else end = at
  }
  const row = rows[first]
  const id = row?.getAttribute('data-row') // provisional streaming text has no durable ID
  if (!id) return null
  const top = row.getBoundingClientRect().top
  return top < viewport.bottom ? {id, offset:top - viewport.top} : null
}

export function restoreBookmark(view: HTMLElement, bookmark: Bookmark): boolean {
  // Row IDs are validated by the guest codec, not raw selectors from output.
  const row = view.querySelector(`[data-row="${bookmark.id}"]`)
  if (!row) return false
  view.scrollTop += row.getBoundingClientRect().top - view.getBoundingClientRect().top - bookmark.offset
  return true
}
