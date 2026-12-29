import { listen } from '@tauri-apps/api/event'

// macOS: WebKit gives no hover to the page of a window without the keyboard
// focus, which the notch never has. The backend sends the cursor's position
// instead (src-tauri/src/platform/macos.rs) and the hover is worked out here:
// the same mouseenter / mouseleave events, and `data-hover` for the styles.
// Nothing is ever sent on Windows, whose WebView does it all.

type Point = [number, number]

let point: Point | null = null
let over: Element[] = []

/** Again at the last position: shapes may have moved under a still cursor. */
export function refreshHover() {
  if (point === null && over.length === 0) return
  const now: Element[] = []
  let element = point && document.elementFromPoint(point[0], point[1])
  while (element) {
    now.push(element)
    element = element.parentElement
  }
  const before = over
  over = now
  // Like a real mouse: left from the inside out, entered from the outside in.
  for (const e of before) {
    if (now.includes(e)) continue
    e.removeAttribute('data-hover')
    e.dispatchEvent(new MouseEvent('mouseleave'))
  }
  for (const e of [...now].reverse()) {
    if (before.includes(e)) continue
    e.setAttribute('data-hover', '')
    e.dispatchEvent(new MouseEvent('mouseenter'))
  }
}

/** Starts following the cursor; returns what stops it. */
export function followCursor(): () => void {
  const unlisten = listen<Point | null>('cursor', (e) => {
    point = e.payload
    refreshHover()
  })
  return () => void unlisten.then((off) => off())
}
