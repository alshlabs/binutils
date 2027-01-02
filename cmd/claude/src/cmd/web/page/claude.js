/** The chats of the server, each with its own Claude Code. */
export const claude = {
  create: async (replaces) => (await (await post('create', { replaces })).json()).chat,
  /** The older conversations, newest first. */
  past: async () => {
    const response = await fetch('/api/past')
    if (!response.ok) throw new Error(await response.text())
    return response.json()
  },
  /** Opens an older conversation, in the place of the chat `replaces`. Returns whether it exists. */
  resume: async (chat, replaces) => (await (await post('resume', { chat, replaces })).json()).found,
  /** Opens a copy of a chat up to the prompt `before`, or of all, and returns its id if that worked. */
  fork: async (chat, before) => {
    const response = await post('fork', { chat, before })
    return response.ok ? (await response.json()).chat : undefined
  },
  /** Moves the tab of a chat to before that of another one, or to the end. */
  reorder: (chat, before) => post('reorder', { chat, before }),
  /** Stops a chat. It can be resumed, unless it is empty. */
  close: (chat) => post('close', { chat }),
  /** Hides the tab of a subagent, and stops it if `stop` is set. */
  closeSubagent: (chat, task, stop) => post('close-subagent', { chat, task, stop }),
  /** Shows the tab of a closed subagent again. */
  openSubagent: (chat, task) => post('open-subagent', { chat, task }),
  /** Returns whether the prompt was sent. */
  send: async (chat, text, files) => (await post('prompt', { chat, text, files })).ok,
  setModel: (chat, model) => post('model', { chat, model }),
  interrupt: (chat) => post('interrupt', { chat }),
  /** The log of a session of Pi from a byte on, by its id or that of the `call` that created it. */
  piLog: ({ session, call, from, signal }) => (
    fetch(`/api/pi?${session ? `session=${session}` : `call=${call}`}&from=${from}`, { signal })),
}

async function post(path, body) {
  const response = await fetch(`/api/${path}`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  }).catch(() => new Response('There is no connection to claude web', { status: 503 }))
  if (!response.ok) alert(await response.text())
  return response
}

/**
 * Calls `onMessages` with lists of `{ chat, time, message }`, now and whenever there are new ones.
 * `first` is set for those that start from the beginning again, as after a lost connection.
 */
export function connect(onMessages, onLost) {
  const events = new EventSource('/api/events')
  let first
  events.onopen = () => {
    first = true
  }
  events.onmessage = ({ data }) => {
    onMessages(JSON.parse(data), first)
    first = false
  }
  // It connects again by itself
  events.onerror = onLost
}
