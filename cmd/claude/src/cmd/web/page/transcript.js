/**
 * What the page shows, built from the messages Claude Code writes with `--output-format
 * stream-json`, and `web` messages from the server around it.
 */
const EMPTY_TRANSCRIPT = {
  session: { commands: [], models: [] },
  rows: [],
  nextKey: 0,
  // The subagents: `id` is that of the call that started them, and the `parent` of their rows;
  // `task` is their own. They run from `time` to `ended`. Those of Pi have `calls`, and their rows are in the log of its `session`.
  // Those with `closed` have no tab
  agents: [],
  // `{ uuid, text, files }` of the prompts Claude Code hasn't taken yet
  queued: [],
  working: false,
  startedAt: undefined,
  seconds: undefined,
  tokens: 0,
  context: undefined,
  // The next prompt Claude Code expects
  suggestion: undefined,
  // The answer that is being streamed: its message, the rows of its blocks, its characters
  stream: { blocks: {}, characters: 0 },
}

/**
 * Adds `[{ chat, time, message }]` to `[{ id, transcript }]`, each to its own chat or a new one.
 * `started` can name a chat that the new one takes the place of, which is kept as `replaces`.
 * `closed` is the last message of a chat. `order` has the ids of the chats, and belongs to none.
 */
export function addToChats(chats, messages) {
  const next = [...chats]
  const byChat = Map.groupBy(messages, ({ chat }) => chat)
  const order = byChat.get('')?.at(-1).message.chats
  byChat.delete('')
  for (const [id, added] of byChat) {
    const own = next.findIndex((chat) => chat.id === id)
    if (added.at(-1).message.subtype === 'closed') {
      if (own !== -1) next.splice(own, 1)
      continue
    }
    const replaces = next[own]?.replaces ?? added[0].message.replaces
    const at = own === -1 ? next.findIndex((chat) => chat.id === replaces) : own
    const transcript = addMessages(next[own]?.transcript ?? EMPTY_TRANSCRIPT, added)
    next.splice(at === -1 ? next.length : at, 1, { id, replaces, transcript })
  }
  if (order) {
    const place = new Map(order.map((id, at) => [id, at]))
    // One that isn't in the order is newer
    next.sort((a, b) => (place.get(a.id) ?? order.length) - (place.get(b.id) ?? order.length))
  }
  return next
}

/** Adds `[{ time, message }]`. Changed rows are replaced, so that only those are rendered again. */
function addMessages(transcript, messages) {
  const next = { ...transcript, rows: [...transcript.rows] }
  for (const { time, message } of messages) add(next, time, message)
  return next
}

/** The tokens written in this turn. They are estimated until Claude Code tells the number. */
export function outputTokens({ tokens, stream }) {
  return tokens + Math.round(stream.characters / 4)
}

function add(next, time, message) {
  const parent = message.parent_tool_use_id ?? undefined
  switch (message.type) {
    case 'web':
      addWeb(next, time, message)
      break
    case 'system':
      if (message.subtype === 'init') {
        // Claude Code also starts turns by itself, when a background task ends
        startTurn(next, time)
        next.session = { ...next.session, model: message.model }
      } else if (message.subtype === 'compact_boundary') {
        next.context = message.compact_metadata?.post_tokens
        push(next, { time, kind: 'note', text: 'The conversation until here was compacted' })
      } else {
        addAgent(next, time, message)
      }
      break
    case 'command_lifecycle':
      takeQueued(next, time, message)
      break
    case 'stream_event':
      if (!parent) addStream(next, time, message.event)
      break
    case 'assistant':
      addAssistant(next, time, message.message, parent)
      break
    case 'user':
      addUser(next, time, message, parent)
      break
    case 'prompt_suggestion':
      // It can come after the next prompt
      if (!next.working) next.suggestion = message.suggestion
      break
    case 'result':
      addResult(next, time, message)
      break
  }
}

function addWeb(next, time, message) {
  const { subtype, uuid, text, files, error } = message
  if (subtype === 'started' || subtype === 'session') next.session = { ...next.session, ...message.session }
  if (subtype === 'error') push(next, { time, kind: 'error', text: error })
  if (subtype === 'prompt') {
    if (next.working) next.queued = [...next.queued, { uuid, text, files }]
    else addPrompt(next, time, { uuid, text, files })
  }
  if (subtype === 'subagent_closed' || subtype === 'subagent_opened') {
    const closed = subtype === 'subagent_closed'
    // All of them, if none is named
    next.agents = next.agents.map((agent) => (
      !message.task || agent.task === message.task ? { ...agent, closed } : agent))
  }
  if (subtype === 'exited') {
    for (const { text, files } of next.queued) push(next, { time, kind: 'prompt', text, files })
    next.queued = []
    endTurn(next, time)
    for (const { id } of next.agents) stopTools(next, id)
    next.agents = next.agents.map((agent) => (agent.status === 'running' ? { ...agent, status: 'stopped', ended: time } : agent))
    push(next, { time, kind: 'error', text: error })
  }
}

/** Claude Code takes a prompt from its queue, between turns or during one, or drops it. */
function takeQueued(next, time, { command_uuid: id, state }) {
  const prompt = next.queued.find(({ uuid }) => uuid === id)
  if (!prompt || state === 'queued') return
  next.queued = next.queued.filter((other) => other !== prompt)
  if (state === 'started') addPrompt(next, time, prompt)
}

function addPrompt(next, time, { uuid, text, files }) {
  startTurn(next, time)
  push(next, { time, kind: 'prompt', uuid, text, files })
}

function startTurn(next, time) {
  if (!next.working) Object.assign(next, { working: true, startedAt: time, tokens: 0, suggestion: undefined })
}

function addAgent(next, time, { subtype, tool_use_id: id, task_id: task, description, subagent_type: type, status, prompt }) {
  const known = next.agents.find((agent) => agent.task === task)
  if (subtype === 'task_started' && known) {
    // Claude continues it. Its messages still name the call that started it first
    next.agents = next.agents.map((agent) => (agent === known ? { ...agent, time, closed: false, status: 'running' } : agent))
    push(next, { time, kind: 'prompt', text: prompt }, known.id)
    return
  }
  if (subtype === 'task_started' && type) {
    next.agents = [...next.agents, { id, task, time, type, description, status: 'running', prompt }]
    push(next, { time, kind: 'prompt', text: prompt }, id)
    return
  }
  const change = {
    task_progress: { activity: description },
    task_notification: { status, ended: time },
  }[subtype]
  if (!change || !known) return
  next.agents = next.agents.map((agent) => (agent === known ? { ...agent, ...change } : agent))
  if (status) stopTools(next, known.id)
}

/** A call of `pi --mode mcp`, which starts a session or continues one. */
function startPi(next, time, { id, input: { prompt = '', session_id: session } }, parent) {
  const known = session && next.agents.find((agent) => agent.session === session)
  const agent = known || { id, task: id, time, type: 'pi', description: prompt.split('\n', 1)[0], session, calls: [] }
  const started = { ...agent, parent, closed: false, status: 'running', activity: 'working', calls: [...agent.calls, { id, time, prompt }] }
  next.agents = known ? next.agents.map((other) => (other === known ? started : other)) : [...next.agents, started]
}

function endPi(next, call, { text, failed }) {
  const agent = next.agents.find(({ calls }) => calls?.some(({ id }) => id === call))
  if (!agent) return
  const session = [...text.matchAll(/^session_id: (\S+)$/gm)].at(-1)?.[1] ?? agent.session
  const ended = { ...agent, session, status: failed ? 'failed' : 'completed' }
  // In a terminal, Claude Code moves long calls to the background. A resumed chat can't tell which
  // session those had
  next.agents = session || failed
    ? next.agents.map((other) => (other === agent ? ended : other))
    : next.agents.filter((other) => other !== agent)
}

/** The blocks of an answer that are shown. */
const SHOWN = ['text', 'thinking', 'tool_use']

function addStream(next, time, event) {
  if (event.type === 'message_start') {
    next.stream = { id: event.message.id, blocks: {}, characters: 0 }
  }
  if (event.type === 'content_block_start') {
    const { type, id, name } = event.content_block
    if (!SHOWN.includes(type)) return
    const row = type === 'tool_use' ? { time, kind: 'tool', id, name, input: {} } : { time, kind: type, text: '' }
    const blocks = { ...next.stream.blocks, [event.index]: push(next, row) }
    next.stream = { ...next.stream, blocks }
  }
  if (event.type === 'content_block_delta') {
    const { text, thinking, partial_json: json } = event.delta
    const added = text ?? thinking ?? ''
    const key = next.stream.blocks[event.index]
    if (added) update(next, (row) => row.key === key, (row) => ({ text: row.text + added }))
    const characters = next.stream.characters + (added || json || '').length
    next.stream = { ...next.stream, characters }
  }
  if (event.type === 'message_delta') {
    next.tokens += event.usage.output_tokens
    next.stream = { ...next.stream, characters: 0 }
  }
}

function addAssistant(next, time, { id, model, content, usage }, parent) {
  const streamed = !parent && next.stream.id === id ? Object.values(next.stream.blocks) : []
  for (const block of content) {
    if (block.type === 'tool_use') {
      const { id, name, input } = block
      const known = update(next, (row) => row.id === id, () => ({ time, input }))
      if (!known) push(next, { time, kind: 'tool', id, name, input }, parent)
      if (name === 'mcp__pi__run') startPi(next, time, block, parent)
    } else if (SHOWN.includes(block.type)) {
      const text = block.text ?? block.thinking
      // The parts can be incomplete, as the server drops them once it has the whole. Its time is
      // the one that is also there after a reload
      const known = update(
        next,
        (row) => streamed.includes(row.key) && row.kind === block.type && !row.whole,
        () => ({ time, text, whole: true }),
      )
      if (!known && text) push(next, { time, kind: block.type, text }, parent)
    }
  }
  // Claude Code writes errors and the output of commands as answers that used no tokens
  if (!usage || model === '<synthetic>') return
  const context = usage.input_tokens + (usage.cache_read_input_tokens ?? 0)
    + (usage.cache_creation_input_tokens ?? 0) + usage.output_tokens
  if (parent) next.agents = next.agents.map((agent) => (agent.id === parent ? { ...agent, model, context } : agent))
  else next.context = context
}

function addUser(next, time, { message, tool_use_result: details }, parent) {
  const blocks = typeof message.content === 'string'
    ? [{ type: 'text', text: message.content }]
    : message.content
  for (const block of blocks) {
    if (block.type === 'tool_result') {
      const result = { text: resultText(details?.report ?? block.content), failed: block.is_error, details }
      update(next, (row) => row.id === block.tool_use_id, () => ({ result }))
      endPi(next, block.tool_use_id, result)
    } else if (block.type === 'text' && parent) {
      // The first one is already there, from the start of the subagent
      const first = next.agents.some(({ id, prompt }) => id === parent && prompt === block.text)
      if (!first) push(next, { time, kind: 'prompt', text: block.text }, parent)
    } else if (block.type === 'text' && block.text.startsWith('[Request interrupted by user')) {
      endTurn(next, time)
      push(next, { time, kind: 'interrupted', text: 'Interrupted' })
    }
    // The server tells the other prompts, as Claude Code repeats only some of them
  }
}

function resultText(content) {
  if (typeof content === 'string') return content
  return (content ?? []).map((block) => block.text ?? `[${block.type}]`).join('\n')
}

function addResult(next, time, { is_error: failed, result, errors, modelUsage }) {
  // An interrupted turn also ends with an error
  const interrupted = next.rows.findLast((row) => !row.parent)?.kind === 'interrupted'
  endTurn(next, time)
  const window = modelUsage?.[next.session.model]?.contextWindow
  if (window) next.session = { ...next.session, window }
  if (failed && !interrupted) {
    const text = result || errors?.join('\n') || 'The turn failed'
    // An error of the API is also written as an answer
    const known = update(next, (row) => !row.parent && row.kind === 'text' && row.text === text, () => ({ kind: 'error' }))
    if (!known) push(next, { time, kind: 'error', text })
  }
}

function endTurn(next, time) {
  if (next.working) next.seconds = Math.max(Math.round((time - next.startedAt) / 1000), 0)
  next.working = false
  next.tokens = outputTokens(next)
  next.stream = EMPTY_TRANSCRIPT.stream
  stopTools(next)
}

/** Ends the tools without a result, as those that were stopped don't get one. */
function stopTools(next, parent) {
  next.agents = next.agents.map((agent) => (
    agent.calls && agent.status === 'running' && agent.parent === parent ? { ...agent, status: 'stopped' } : agent))
  next.rows = next.rows.map((row) => (
    row.kind === 'tool' && !row.result && row.parent === parent ? { ...row, result: { text: '' } } : row))
}

/** Adds a row to the conversation with Claude, or to that of the subagent `parent` started. */
function push(next, row, parent) {
  const key = next.nextKey++
  next.rows.push({ ...row, key, parent })
  return key
}

/** Changes the last row that matches, and returns whether there is one. */
function update(next, matches, change) {
  const at = next.rows.findLastIndex(matches)
  if (at === -1) return false
  next.rows[at] = { ...next.rows[at], ...change(next.rows[at]) }
  return true
}
