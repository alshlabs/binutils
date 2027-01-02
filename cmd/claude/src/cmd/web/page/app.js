import {
  Component, html, useEffect, useLayoutEffect, useMemo, useReducer, useRef, useState,
} from '/vendor/htm-preact.js'
import { claude, connect } from '/claude.js'
import { addText, EMPTY_LOG, shownEntries } from '/log.js'
import { PreactRouter, useRouter, useRouteParams } from '/router.js'
import { addToChats, outputTokens } from '/transcript.js'

const PAST_SHOWN = 10
const SPINNER = '·✢✳✶✻✽✻✶✳✢'

// `[{ id, transcript }]`, in the order they were started. Popovers are outside of `App`, so it isn't
// its state
let chats = []
let connected = true
// Those that were closed in another browser window while this one showed them
const closed = new Set()
const views = new Set()
const updateViews = () => {
  for (const update of views) update()
}
connect((messages, first) => {
  const [, shown] = location.pathname.split('/')
  if (!first && messages.some(({ chat, message }) => chat === shown && message.subtype === 'closed')) closed.add(shown)
  chats = addToChats(first ? [] : chats, messages)
  connected = true
  updateViews()
}, () => {
  connected = false
  updateViews()
})
// Popovers are shown in the chat that is active, which moves this element to itself
const popover = document.createElement('div')

/** Shows a chat in the place of one that is gone, unless it is already shown. */
function replaceShown(id) {
  // Navigating to the same address takes the focus from the prompt
  if (location.pathname !== `/${id}`) navigation.navigate(`/${id}`, { history: 'replace' })
}

function useChats() {
  const [, update] = useReducer(() => ({}), {})
  useLayoutEffect(() => {
    views.add(update)
    return () => views.delete(update)
  }, [])
  return chats
}

function App() {
  const chats = useChats()
  const { job, subagent } = useRouteParams()

  const first = chats[0]?.id
  useEffect(() => {
    if (!job && first) navigation.navigate(`/${first}`, { history: 'replace' })
  }, [job, first])

  const active = chats.find((chat) => chat.id === job)
  // The address can be that of an older conversation, which isn't open yet
  const [missing, setMissing] = useState()
  const unknown = job && first && !active
  const next = unknown && (chats.find(({ replaces }) => replaces === job)?.id ?? (closed.has(job) && first))
  useEffect(() => {
    if (next) {
      closed.delete(job)
      replaceShown(next)
    } else if (unknown) {
      claude.resume(job).then((found) => !found && setMissing(job))
    }
  }, [job, unknown, next])
  const create = async () => navigation.navigate(`/${await claude.create()}`)
  const clear = async (id) => replaceShown(await claude.create(id))
  const close = async (id) => {
    const at = chats.findIndex((chat) => chat.id === id)
    const { working, agents } = chats[at].transcript
    const running = working || agents.some(({ status }) => status === 'running')
    if (running && !confirm('Claude is still working in this chat. Stop it and close the chat?')) return
    if (id === job) {
      const next = (chats[at + 1] ?? chats[at - 1])?.id ?? await claude.create()
      // First, as the address of a closed chat resumes it
      await navigation.navigate(`/${next}`, { history: 'replace' }).finished
    }
    claude.close(id)
  }
  // All chats are in the same folder
  const session = (active ?? chats[0])?.transcript.session ?? {}
  const folder = session.cwd?.split(/[\\/]/).findLast(Boolean) ?? 'claude web'
  const working = chats.some((chat) => chat.transcript.working)
  useEffect(() => {
    document.title = working ? `✻ ${folder}` : folder
  }, [working, folder])

  // The other chats are only hidden, so that they keep their draft and scroll position
  return html`
    <${Tabs} chats=${chats} selected=${job} onNew=${create} onClose=${close} />
    ${!connected && html`<div class="lost">There is no connection to claude web. Is it still running?</div>`}
    <main>
      ${unknown && missing === job && html`<div class="missing">There is no chat ${job}</div>`}
      ${chats.map((chat) => html`
        <${Chat} key=${chat.id} id=${chat.id} transcript=${chat.transcript} active=${chat === active}
          subagent=${chat === active ? subagent : undefined} open=${chats.length} onNew=${create} onClear=${clear} />`)}
    </main>
  `
}

/** Keeps the selected tab in view. */
function useSelectedInView(selected) {
  const view = useRef()
  useEffect(() => {
    view.current?.querySelector('.selected')?.scrollIntoView({ block: 'nearest', inline: 'nearest' })
  }, [selected])
  return view
}

function Tabs({ chats, selected, onNew, onClose }) {
  const view = useSelectedInView(selected)
  return html`
    <nav class="chats">
      <div ref=${view}>
        ${chats.map(({ id, transcript: { rows, working } }) => {
          const title = rows.find((row) => row.kind === 'prompt' && !row.parent)?.text ?? 'new chat'
          return html`
            <div key=${id} class=${`tab ${id === selected ? 'selected' : ''}`}>
              <a aria-current=${id === selected} title=${title} href=${`/${id}`}>${working && '✻ '}${title}</a>
              <button title="Close this chat and stop Claude in it" aria-label="Close" onClick=${() => onClose(id)}>×</button>
            </div>`
        })}
      </div>
      <button onClick=${onNew}>+ new</button>
    </nav>
  `
}

const AGENT_MARKS = { running: '✻ ', completed: '' }

function Agents({ chat, agents, selected }) {
  const view = useSelectedInView(selected)
  return html`
    <nav class="agents">
      <div ref=${view}>
        <a class=${selected ? '' : 'selected'} aria-current=${!selected} href=${`/${chat}`}>main</a>
        ${agents.map(({ task, type, description, activity, status }) => html`
          <a key=${task} class=${task === selected ? 'selected' : ''} aria-current=${task === selected}
            title=${`${type}: ${description}\n${status === 'running' ? activity : status}`} href=${`/${chat}/${task}`}>
            ${AGENT_MARKS[status] ?? '✗ '}${type}: ${description}
          </a>`)}
      </div>
    </nav>
  `
}

/** `subagent` is the one whose conversation is shown. */
function Chat({ id, transcript, active, subagent, open, onNew, onClear }) {
  const router = useRouter()
  const models = router.href({ popover: 'model' })
  const [expand, setExpand] = useState(false)
  const { session, rows, agents, queued, working, startedAt, seconds, context } = transcript

  const interrupt = () => claude.interrupt(id)
  const prompts = useMemo(
    () => rows.filter((row) => row.kind === 'prompt' && !row.parent).map((row) => row.text),
    [rows],
  )
  const commands = useMemo(() => [...session.commands, RESUME], [session.commands])
  const empty = !rows.length && !queued.length
  const send = (text) => {
    if (text.trim() === '/model') {
      navigation.navigate(models)
      return
    }
    if (text.trim() === '/resume') {
      // An empty chat already shows the list
      if (!empty) onNew()
      return
    }
    // Claude Code would go on under another id, which no address leads to
    if (/^\/(clear|new|reset)(\s|$)/.test(text)) {
      if (!empty) onClear(id)
      return
    }
    if (subagent) navigation.navigate(`/${id}`)
    return claude.send(id, text)
  }
  const percent = session.window && context && ` (${Math.round((context / session.window) * 100)}%)`
  return html`
    <section class=${active ? 'active' : ''}>
      ${agents.length > 0 && html`<${Agents} chat=${id} agents=${agents} selected=${subagent} />`}
      <div class="logs">
        ${subagent && !agents.some(({ task }) => task === subagent) && html`
          <div class="missing">There is no subagent ${subagent} in this chat</div>`}
        <${Conversation} key="main" all=${rows} shown=${!subagent} queued=${queued} cwd=${session.cwd} expand=${expand}>
          ${!rows.length && html`<div class="hint">Claude works in ${session.cwd} without asking for permission. Type / for commands.</div>`}
          ${empty && html`<${Resume} chat=${id} open=${open} />`}
        <//>
        ${agents.map((agent) => (agent.calls
          ? html`<${PiConversation} key=${agent.id} agent=${agent} shown=${agent.task === subagent} cwd=${session.cwd} expand=${expand} />`
          : html`<${Conversation} key=${agent.id} all=${rows} of=${agent.id} shown=${agent.task === subagent} queued=${NONE}
              cwd=${session.cwd} expand=${expand} />`))}
      </div>
      ${working && html`<${Working} tokens=${outputTokens(transcript)} onInterrupt=${interrupt} />`}
      <${Prompt} prompts=${prompts} commands=${commands} working=${working} active=${active}
        onSend=${send} onInterrupt=${interrupt} />
      <footer>
        <label><input type="checkbox" checked=${expand} onChange=${(event) => setExpand(event.target.checked)} /> expand</label>
        <span class="folder" title=${session.cwd}>${session.cwd} <b>${session.branch}</b></span>
        <a href=${models} title="Change the model">${session.model}</a>
        <span><span class="note">${working ? html`<${Timer} startedAt=${startedAt} />` : seconds !== undefined && duration(seconds)}</span> ${context && thousands(context)}${percent}</span>
      </footer>
    </section>
  `
}

const NONE = []
const RESUME = { name: 'resume', description: 'Continue an older conversation' }

/** The conversation with Claude, or `of` a subagent. */
function Conversation({ all, of, ...props }) {
  // Claude Code doesn't tell all of its thinking
  const rows = useMemo(() => all.filter((row) => row.parent === of && (row.kind !== 'thinking' || row.text)), [all, of])
  return html`<${Log} rows=${rows} ...${props} />`
}

const POLL_MS = 1000

/** A session of Pi, which writes what it does to a log. */
function PiConversation({ agent: { id, session, status, calls }, shown, cwd, expand }) {
  const [log, setLog] = useState(EMPTY_LOG)
  const [error, setError] = useState()
  const position = useRef({ bytes: 0, decoder: new TextDecoder() })
  const running = status === 'running'

  useEffect(() => {
    if (!shown) return
    const abort = new AbortController()
    const { signal } = abort
    let timer
    const load = async () => {
      try {
        while (true) {
          const { bytes, decoder } = position.current
          const response = await claude.piLog({ session, call: id, from: bytes, signal })
          if (response.status === 416) {
            // The log was deleted and started again
            position.current = { bytes: 0, decoder: new TextDecoder() }
            setLog(EMPTY_LOG)
            continue
          }
          if (!response.ok) throw new Error(await response.text())
          const body = await response.arrayBuffer()
          if (signal.aborted) return
          setError()
          if (!body.byteLength) break
          position.current.bytes += body.byteLength
          const text = decoder.decode(body, { stream: true })
          setLog((log) => addText(log, text))
        }
      } catch (error) {
        if (signal.aborted) return
        setError(error.message)
        if (!running) return
      }
      // Also after the end, as Pi goes on for a moment when it is interrupted
      timer = setTimeout(load, POLL_MS)
    }
    load()
    return () => {
      abort.abort()
      clearTimeout(timer)
    }
  }, [shown, session, running])

  const rows = useMemo(() => {
    const entries = shownEntries(log)
    if (entries.length) return entries.flatMap((entry, key) => piRow(entry, key, calls) ?? [])
    const text = error ?? (running ? 'Waiting for the log of Pi. An older pi only shows it at the end.' : 'There is no log')
    const time = calls.at(-1).time
    return [
      ...calls.map(({ time, prompt }, key) => ({ key, time, kind: 'prompt', text: prompt })),
      { key: 'missing', time, kind: 'note', text },
    ]
  }, [log, calls, error, running])
  return html`<${Log} rows=${rows} shown=${shown} queued=${NONE} cwd=${cwd} expand=${expand} />`
}

// The entries of a log stay the same, so that only new ones are rendered
const piRows = new WeakMap()

/** The row of an entry of the log, if it is shown. */
function piRow(entry, key, calls) {
  if (!piRows.has(entry)) piRows.set(entry, newPiRow(entry, key, calls))
  return piRows.get(entry)
}

function newPiRow({ time: at, kind, tool, text }, key, calls) {
  const row = { key, time: Date.parse(at), kind: 'note', text }
  if (kind === 'info' && text.startsWith('tokens: ')) return
  if (kind === 'start') {
    const prompt = calls.find(({ id }) => text.endsWith(` for ${id}`))?.prompt
    return prompt ? { ...row, kind: 'prompt', text: prompt } : row
  }
  if (kind === 'tool') return { ...row, kind, name: tool, input: { command: text }, result: { text: '' } }
  return ['text', 'thinking', 'error'].includes(kind) ? { ...row, kind } : row
}

function Log({ rows, shown, queued, cwd, expand, children }) {
  const view = useRef()
  const follow = useRef(true)
  const lastTop = useRef(0)

  const toEnd = () => {
    view.current.scrollTop = view.current.scrollHeight
  }
  useLayoutEffect(() => {
    // A prompt is also followed by the one who scrolled up before sending it
    if (rows.at(-1)?.kind === 'prompt') follow.current = true
    if (follow.current) toEnd()
  }, [rows, queued, expand])
  useEffect(() => {
    const observer = new ResizeObserver(() => {
      if (follow.current) toEnd()
    })
    observer.observe(view.current)
    return () => observer.disconnect()
  }, [])
  const onScroll = ({ currentTarget: { scrollHeight, scrollTop, clientHeight } }) => {
    // Resizing can also leave the end, but only the user scrolls up from it
    if (scrollHeight - scrollTop - clientHeight < 10) follow.current = true
    else if (scrollTop < lastTop.current) follow.current = false
    lastTop.current = scrollTop
  }

  return html`
    <div class=${`log ${shown ? 'shown' : ''}`} ref=${view} onScroll=${onScroll}>
      ${children}
      ${rows.map((row) => html`<${Row} key=${row.key} row=${row} cwd=${cwd} expand=${expand} />`)}
      ${queued.map(({ uuid, text }) => html`
        <div key=${uuid} class="row prompt queued">
          <span>></span><div class="body text">${text}</div><time>queued</time>
        </div>`)}
    </div>
  `
}

/** The older conversations of this folder. One that is chosen takes the place of the empty chat. */
function Resume({ chat, open }) {
  const [past, setPast] = useState([])
  const [error, setError] = useState()
  const [all, setAll] = useState(false)
  useEffect(() => {
    claude.past().then(setPast, ({ message }) => setError(message))
    // A chat that is opened leaves the list, and one that is closed joins it
  }, [open])
  if (error) return html`<div class="error">The older conversations can't be listed: ${error}</div>`
  if (!past.length) return null

  const onClick = async (event, id) => {
    // Those open it in another browser tab
    if (event.ctrlKey || event.metaKey || event.shiftKey) return
    event.preventDefault()
    if (await claude.resume(id, chat)) replaceShown(id)
  }
  return html`
    <b class="past">Resume</b>
    <div class="resume" onKeyDown=${moveFocus}>
      ${past.slice(0, all ? undefined : PAST_SHOWN).map(({ id, time, title, branch, context }) => html`
        <a key=${id} href=${`/${id}`} title=${`${title}\n${new Date(time).toLocaleString()}`} onClick=${(event) => onClick(event, id)}>
          <span>${age((Date.now() - time) / 1000)}</span><span>${title}</span><span>${branch}</span><span>${context && thousands(context)}</span>
        </a>`)}
      ${!all && past.length > PAST_SHOWN && html`<button onClick=${() => setAll(true)}>… ${past.length - PAST_SHOWN} more</button>`}
    </div>
  `
}

/** Moves between the rows of a list with Up and Down, and from the first one to the prompt. */
function moveFocus(event) {
  if (event.key !== 'ArrowUp' && event.key !== 'ArrowDown') return
  event.preventDefault()
  const { previousElementSibling: before, nextElementSibling: after } = event.target
  if (event.key === 'ArrowDown') after?.focus()
  else if (before) before.focus()
  else focusPrompt()
}

function focusPrompt() {
  document.querySelector('section.active textarea')?.focus()
}

/** The popover that changes the model of the chat. */
function Models() {
  const router = useRouter()
  const { job } = router.params
  const { models, model: current } = useChats().find((chat) => chat.id === job)?.transcript.session ?? { models: [] }
  // The default is one of the others
  const known = models.filter(({ value }) => value !== 'default')
  const recent = known.filter(({ overflow }) => !overflow)
  const [all, setAll] = useState(false)
  const shown = all || !recent.some((model) => model.resolvedModel === current) ? known : recent
  const list = useRef()

  useEffect(() => {
    const row = all ? list.current.children[recent.length] : list.current.querySelector('.current')
    row?.focus()
  }, [all, models])
  useEffect(() => {
    // Before the chat, where Escape interrupts
    const onKey = (event) => {
      if (event.key !== 'Escape') return
      event.stopPropagation()
      router.closeOutlet('popover')
    }
    addEventListener('keydown', onKey, { capture: true })
    return () => {
      removeEventListener('keydown', onKey, { capture: true })
      focusPrompt()
    }
  }, [])

  const choose = (value) => {
    claude.setModel(job, value)
    router.closeOutlet('popover')
  }
  return html`
    <div class="menu" ref=${list} onKeyDown=${moveFocus}>
      ${shown.map(({ value, resolvedModel, displayName, description }) => html`
        <button key=${value} class=${resolvedModel === current ? 'current' : ''} onClick=${() => choose(value)}>
          <span>${displayName}</span><span>${description}</span>${resolvedModel === current && html`<span>current</span>`}
        </button>`)}
      ${shown.length < known.length && html`
        <button onClick=${() => setAll(true)}><span>… ${known.length - shown.length} older</span></button>`}
    </div>
  `
}

function age(seconds) {
  if (seconds < 3600) return `${Math.floor(seconds / 60)}m ago`
  if (seconds < 86400) return `${Math.floor(seconds / 3600)}h ago`
  return `${Math.floor(seconds / 86400)}d ago`
}

class Row extends Component {
  shouldComponentUpdate(next) {
    return next.row !== this.props.row || next.expand !== this.props.expand || next.cwd !== this.props.cwd
  }

  render({ row, cwd, expand }) {
    const at = new Date(row.time)
    const state = row.kind === 'tool' && (row.result ? row.result.failed && 'failed' : 'pending')
    return html`
      <div class=${`row ${row.kind} ${state || ''}`}>
        ${row.kind === 'prompt' && html`<span>></span>`}
        <${BODIES[row.kind] ?? Text} row=${row} cwd=${cwd} expand=${expand} />
        <time title=${at.toLocaleString()}>${at.toLocaleTimeString('en-GB')}</time>
      </div>
    `
  }
}

const BODIES = { text: Answer, thinking: Thinking, tool: Tool }

function Text({ row }) {
  return html`<div class=${`body text ${row.kind === 'interrupted' ? 'error' : ''}`}>${row.text}</div>`
}

/** The text as Claude wrote it, with its code and bold styled but their marks kept. */
function Answer({ row }) {
  const parts = row.text.split(/^(```[^]*?(?:^```$|$(?![^])))/m)
  return html`<div class="body text">${parts.map((part, at) => (at % 2
    ? html`<span class="fence">${part}</span>`
    // The fence is a block of its own, so the line breaks around it aren't needed
    : inline(part.replace(at > 0 ? /^\n/ : '', '').replace(at < parts.length - 1 ? /\n$/ : '', ''))))}</div>`
}

function inline(text) {
  return text.split(/(`[^`\n]+`|\*\*[^*\n]+\*\*)/).map((part, at) => {
    if (at % 2 === 0) return part
    return part.startsWith('`') ? html`<code>${part}</code>` : html`<b>${part}</b>`
  })
}

/** One line that opens, with the names of all rows in a column. */
function Fold({ name, preview, expand, children }) {
  return html`
    <details class="body" open=${expand}>
      <summary><span class="name">${name}</span><span class="preview">  ${preview.slice(0, 500).replace(/\s+/g, ' ')}</span></summary>
      ${children}
    </details>
  `
}

function Thinking({ row: { text }, expand }) {
  return html`<${Fold} name="thinking" preview=${text} expand=${expand}><div class="text">${text}</div><//>`
}

function Tool({ row: { name, input, result }, cwd, expand }) {
  const shown = argument(input, cwd)
  return html`
    <${Fold} name=${name === 'Edit' ? 'Update' : name} preview=${shown} expand=${expand}>
      <div class="text">${shown}</div>
      <${Result} input=${input} result=${result} />
    <//>
  `
}

/** The argument that says most about a call. */
function argument(input, cwd) {
  if (input.todos) {
    const done = input.todos.filter(({ status }) => status === 'completed').length
    return `${done} of ${input.todos.length} done`
  }
  const path = input.file_path ?? input.notebook_path
  if (path) return path.startsWith(`${cwd}/`) ? path.slice(cwd.length + 1) : path
  return input.command ?? input.pattern ?? input.url ?? input.query ?? input.description
    ?? Object.values(input).find((value) => typeof value === 'string') ?? ''
}

function Result({ input, result }) {
  if (input.todos) {
    return input.todos.map(({ content, status }) => html`
      <div class=${status === 'completed' ? 'note' : ''}>${status === 'completed' ? '☒' : '☐'} ${status === 'in_progress' ? html`<b>${content}</b>` : content}</div>`)
  }
  if (!result) return null
  const patch = !result.failed && result.details?.structuredPatch
  if (patch?.length) return html`<${Diff} patch=${patch} />`
  return html`<div class="text result">${result.text.trimEnd()}</div>`
}

function Diff({ patch }) {
  const lines = []
  for (const hunk of patch) {
    let before = hunk.oldStart
    let after = hunk.newStart
    for (const line of hunk.lines) {
      if (line.startsWith('-')) {
        lines.push({ number: before++, kind: 'removed', line })
      } else if (line.startsWith('+')) {
        lines.push({ number: after++, kind: 'added', line })
      } else {
        before++
        lines.push({ number: after++, kind: '', line })
      }
    }
  }
  return lines.map(({ number, kind, line }) => html`
    <div class=${`line ${kind}`}><span>${number}</span><span>${line}</span></div>`)
}

function useTick() {
  const [tick, setTick] = useState(0)
  useEffect(() => {
    const timer = setInterval(() => setTick((tick) => tick + 1), 120)
    return () => clearInterval(timer)
  }, [])
  return tick
}

function Timer({ startedAt }) {
  useTick()
  return duration(Math.max(Math.floor((Date.now() - startedAt) / 1000), 0))
}

function Working({ tokens, onInterrupt }) {
  const tick = useTick()
  return html`
    <div class="working">
      ${SPINNER[tick % SPINNER.length]} Working… ${thousands(tokens)} tokens · <button onClick=${onInterrupt}>esc to interrupt</button>
    </div>
  `
}

function Prompt({ prompts, commands, working, active, onSend, onInterrupt }) {
  const [text, setText] = useState('')
  const [height, setHeight] = useState()
  const [selected, setSelected] = useState(0)
  const [closed, setClosed] = useState(false)
  // How many prompts back the box shows, and what was typed before
  const history = useRef({ back: 0, draft: '' })
  const box = useRef()
  const caret = useRef()
  const list = useRef()
  const popovers = useRef()

  const typed = /^\/(\S*)$/.exec(text)?.[1]
  const menu = typed === undefined || closed ? [] : commands.filter(({ name }) => name.startsWith(typed))

  useLayoutEffect(() => {
    const { style } = box.current
    style.height = 'auto'
    style.height = height === undefined ? `${box.current.scrollHeight}px` : `${height}px`
    if (caret.current !== undefined) box.current.setSelectionRange(caret.current, caret.current)
    caret.current = undefined
  }, [text, height])
  useLayoutEffect(() => {
    if (active) popovers.current.append(popover)
  }, [active])
  useEffect(() => {
    if (active) box.current.focus()
  }, [active])
  useEffect(() => {
    list.current?.querySelector('.selected')?.scrollIntoView({ block: 'nearest' })
  }, [selected, menu.length])
  useEffect(() => {
    const onKey = (event) => {
      if (!active || event.isComposing) return
      // Typing goes to the prompt after a click elsewhere. Space is left alone, as it opens rows
      const types = event.key.length === 1 && event.key !== ' ' && !event.ctrlKey && !event.altKey && !event.metaKey
      if (types) box.current.focus()
      if (event.key !== 'Escape') return
      if (menu.length) setClosed(true)
      else if (working) onInterrupt()
    }
    addEventListener('keydown', onKey)
    return () => removeEventListener('keydown', onKey)
  })

  const change = (text) => {
    setText(text)
    setSelected(0)
    setClosed(false)
  }
  const send = async (text) => {
    if (!text.trim()) return
    history.current = { back: 0, draft: '' }
    change('')
    if (await onSend(text) === false) change(text)
  }
  const complete = (name) => {
    change(`/${name} `)
    box.current.focus()
  }
  /** Shows an older or newer prompt, and returns whether there is one. */
  const browse = (by) => {
    const { back, draft } = history.current
    const to = back + by
    if (to < 0 || to > prompts.length) return false
    history.current = { back: to, draft: back ? draft : text }
    const shown = to ? prompts[prompts.length - to] : history.current.draft
    setText(shown)
    // A browsed command must not open the menu, which takes the same keys
    setClosed(true)
    // So that the same key goes on through the prompts, also past one with several lines
    caret.current = by > 0 ? 0 : shown.length
    return true
  }
  /** Goes from the empty box to the older conversations, and returns whether they are shown. */
  const toResume = () => {
    const link = !text && box.current.closest('section').querySelector('.resume a')
    if (link) link.focus()
    return Boolean(link)
  }
  const onKeyDown = (event) => {
    if (event.isComposing || event.ctrlKey || event.altKey || event.metaKey) return
    const { key, shiftKey } = event
    const { selectionStart, selectionEnd, value } = box.current
    let handled = true
    if (menu.length && (key === 'ArrowUp' || key === 'ArrowDown')) {
      setSelected((selected + (key === 'ArrowUp' ? menu.length - 1 : 1)) % menu.length)
    } else if (menu.length && key === 'Tab') {
      complete(menu[selected].name)
    } else if (key === 'Enter' && !shiftKey) {
      send(menu.length ? `/${menu[selected].name}` : text)
    } else if (key === 'ArrowUp' && !shiftKey) {
      handled = (selectionEnd === 0 || oneLine(box.current)) && browse(1)
    } else if (key === 'ArrowDown' && !shiftKey) {
      handled = (selectionStart === value.length || oneLine(box.current)) && (browse(-1) || toResume())
    } else {
      handled = false
    }
    if (handled) event.preventDefault()
  }
  const onDrag = (event) => {
    if (!event.target.hasPointerCapture(event.pointerId)) return
    const bottom = box.current.getBoundingClientRect().bottom
    setHeight(Math.max(bottom - event.clientY - 10, 18))
  }

  return html`
    <div class="divider" title="Drag to resize, double-click to reset"
      onPointerDown=${(event) => event.target.setPointerCapture(event.pointerId)}
      onPointerMove=${onDrag}
      onDblClick=${() => setHeight(undefined)} />
    ${menu.length > 0 && html`
      <div class="menu" ref=${list}>
        ${menu.map(({ name, description }, at) => html`
          <button key=${name} class=${at === selected ? 'selected' : ''} onClick=${() => complete(name)}>
            <span>/${name}</span><span>${description}</span>
          </button>`)}
      </div>`}
    <div ref=${popovers} />
    <div class="box">
      <span>></span>
      <textarea ref=${box} rows="1" aria-label="Prompt" spellcheck=${false} value=${text}
        onInput=${(event) => change(event.target.value)} onKeyDown=${onKeyDown} />
    </div>
  `
}

/** Whether the text takes one line, also after wrapping. */
function oneLine(box) {
  const height = box.style.height
  box.style.height = 'auto'
  const one = box.scrollHeight < 2 * parseFloat(getComputedStyle(box).lineHeight)
  box.style.height = height
  return one
}

function duration(seconds) {
  return seconds < 60 ? `${seconds}s` : `${Math.floor(seconds / 60)}m${seconds % 60}s`
}

function thousands(count) {
  if (count < 1000) return count
  return count < 10000 ? `${(count / 1000).toFixed(1)}k` : `${Math.round(count / 1000)}k`
}

const router = new PreactRouter({ root: document.body })
// The same component for all, so that it keeps its state
for (const path of ['/:job', '/:job/:subagent', '/*']) router.path(path, ({ mount }) => mount(App))
router.outlet('popover', { root: popover, default: true }).path('/model', ({ mount }) => mount(Models))
router.bootstrap()
