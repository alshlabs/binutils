import {
  Component, html, render, useEffect, useLayoutEffect, useMemo, useRef, useState,
} from '/vendor/htm-preact.js'
import { addText, EMPTY_LOG, lastUsage, shownEntries } from '/log.js'

const POLL_MS = 1000
const ENDED_ROWS = 3

/** Calls `load` now and then a second after each call ends, until the component is gone. */
function usePoll(load) {
  useEffect(() => {
    const abort = new AbortController()
    let timer
    const next = async () => {
      await load(abort.signal)
      if (!abort.signal.aborted) timer = setTimeout(next, POLL_MS)
    }
    next()
    return () => {
      abort.abort()
      clearTimeout(timer)
    }
  }, [])
}

function App() {
  const [sessions, setSessions] = useState([])
  const [error, setError] = useState('Loading')
  const [height, setHeight] = useState()
  const [selected, setSelected] = useState(location.hash.slice(1))

  useEffect(() => {
    const onHash = () => setSelected(location.hash.slice(1))
    addEventListener('hashchange', onHash)
    return () => removeEventListener('hashchange', onHash)
  }, [])

  usePoll(async (signal) => {
    try {
      const response = await fetch('/api/sessions', { signal })
      if (!response.ok) throw new Error(await response.text())
      setSessions(await response.json())
      setError('')
    } catch (error) {
      setError(`Not up to date: ${error.message}`)
    }
  })

  const running = sessions.filter((session) => session.status === 'running').length
  useEffect(() => {
    document.title = `${running} running - pi sessions`
  }, [running])

  // With the table's header; the other sessions are reached by scrolling
  const rows = 1 + running + Math.min(sessions.length - running, ENDED_ROWS)
  const onDrag = (event) => {
    // The sessions start at the top of the window
    if (event.target.hasPointerCapture(event.pointerId)) setHeight(event.clientY)
  }
  const session = sessions.find((session) => session.id === selected)
  return html`
    <div id="sessions" style=${{ '--rows': rows, height: height && `${height}px` }}>
      ${error && html`<p class="error">${error}</p>`}
      <${Sessions} sessions=${sessions} selected=${selected} />
    </div>
    ${selected && html`
      <div id="divider" title="Drag to resize, double-click to reset"
        onPointerDown=${(event) => event.target.setPointerCapture(event.pointerId)}
        onPointerMove=${onDrag}
        onDblClick=${() => setHeight(undefined)} />
      <div id="session">
        <${Log} key=${selected} id=${selected} session=${session} />
      </div>`}
  `
}

function Sessions({ sessions, selected }) {
  if (!sessions.length) return html`<p>No sessions.</p>`
  return html`
    <table>
      <thead>
        <tr>
          <th class="id">Session</th><th class="status">Status</th><th class="age">Active</th>
          <th>Task</th><th>Folder</th>
        </tr>
      </thead>
      <tbody>
        ${sorted(sessions).map((session) => html`
          <tr key=${session.id} class=${session.id === selected && 'selected'}>
            <td class="id"><a href=${`#${session.id}`}>${session.id}</a></td>
            <td class=${`status ${session.status}`}>${session.status}</td>
            <td class="age">${age(session.idle_secs)}</td>
            <td title=${session.task}>${session.task}</td>
            <td title=${session.cwd}>${session.cwd}</td>
          </tr>`)}
      </tbody>
    </table>
  `
}

/** Running sessions by ID, so that they stay in place, then the others by last activity. */
function sorted(sessions) {
  const rank = (session) => (session.status === 'running' ? -1 : session.idle_secs)
  return [...sessions].sort((a, b) => rank(a) - rank(b) || (a.id < b.id ? -1 : 1))
}

function age(seconds) {
  if (seconds < 60) return `${seconds}s ago`
  if (seconds < 3600) return `${Math.floor(seconds / 60)}m ago`
  if (seconds < 86400) return `${Math.floor(seconds / 3600)}h ago`
  return `${Math.floor(seconds / 86400)}d ago`
}

function Log({ id, session }) {
  const [log, setLog] = useState(EMPTY_LOG)
  const [error, setError] = useState('')
  const [expand, setExpand] = useState(false)
  const position = useRef({ bytes: 0, decoder: new TextDecoder() })
  const view = useRef()
  const follow = useRef(true)
  const lastTop = useRef(0)

  usePoll(async (signal) => {
    try {
      while (true) {
        const { bytes, decoder } = position.current
        const url = `/api/sessions/${encodeURIComponent(id)}/log?from=${bytes}`
        const response = await fetch(url, { signal })
        if (response.status === 416) {
          // The log was deleted and started again
          position.current = { bytes: 0, decoder: new TextDecoder() }
          setLog(EMPTY_LOG)
          continue
        }
        if (!response.ok) throw new Error(await response.text())
        const body = await response.arrayBuffer()
        setError('')
        if (!body.byteLength) return
        position.current.bytes += body.byteLength
        const text = decoder.decode(body, { stream: true })
        setLog((log) => addText(log, text))
      }
    } catch (error) {
      if (!signal.aborted) setError(error.message)
    }
  })

  const toEnd = () => {
    view.current.scrollTop = view.current.scrollHeight
  }
  useLayoutEffect(() => {
    if (follow.current) toEnd()
  }, [log, expand])
  useEffect(() => {
    const observer = new ResizeObserver(() => {
      if (follow.current) toEnd()
    })
    observer.observe(view.current)
    return () => observer.disconnect()
  }, [])
  const onScroll = () => {
    const { scrollHeight, scrollTop, clientHeight } = view.current
    // Resizing can also leave the end, but only the user scrolls up from it
    if (scrollHeight - scrollTop - clientHeight < 10) follow.current = true
    else if (scrollTop < lastTop.current) follow.current = false
    lastTop.current = scrollTop
  }

  const entries = useMemo(() => shownEntries(log), [log])
  const lastInfo = (start) => entries.findLast(
    (entry) => entry.kind === 'info' && entry.text.startsWith(start))?.text
  const level = / thinking=(\S+)/.exec(lastInfo('model='))?.[1]
  const now = session?.status === 'running' ? session.now : undefined
  const { time, speed, context, percent } = useMemo(() => lastUsage(entries, now), [entries, now])
  const shown = useMemo(() => {
    // The bar at the bottom shows the last of these
    const visible = entries.filter((entry) => !entry.text.startsWith('tokens: ') || entry.kind !== 'info')
    return visible.map((entry, at) => html`
      <${Entry} key=${at} entry=${entry}
        open=${expand || (entry.kind === 'thinking' && at === visible.length - 1)} />`)
  }, [entries, expand])
  return html`
    <div id="log" ref=${view} onScroll=${onScroll}>${shown}</div>
    <footer>
      <span>
        <label><input type="checkbox" checked=${expand} onChange=${(event) => setExpand(event.target.checked)} /> expand</label>
        ${' '}${session?.model} ${level}
      </span>
      ${error && html`<span class="error">${error}</span>`}
      <span>${time} ${speed !== undefined && `${speed} tok/s`} ${context && thousands(context)}${percent}</span>
    </footer>
  `
}

function thousands(count) {
  return count < 1000 ? count : `${Math.round(count / 1000)}k`
}

class Entry extends Component {
  shouldComponentUpdate(next) {
    return next.entry !== this.props.entry || next.open !== this.props.open
  }

  render({ entry: { time, kind, tool, text, output }, open }) {
    const at = new Date(time)
    return html`
      <div class=${`entry ${kind}`}>
        <time title=${at.toLocaleString()}>${at.toLocaleTimeString('en-GB')}</time>
        ${kind === 'thinking' || kind === 'tool'
          ? html`
            <details open=${open}>
              <summary>
                <span class="name">${tool ?? kind}</span>
                <span class="preview">  ${text.slice(0, 500).replace(/\s+/g, ' ')}</span>
              </summary>
              ${text}${output && `\n\n${output}`}
            </details>`
          : html`<div>${text}</div>`}
      </div>
    `
  }
}

render(html`<${App} />`, document.body)
