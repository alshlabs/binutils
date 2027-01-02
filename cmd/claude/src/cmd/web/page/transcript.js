/**
 * What the page shows, built from the messages Claude Code writes with `--output-format
 * stream-json`, and `web` messages from the server around it.
 */
const EMPTY_TRANSCRIPT = {
  session: { commands: [] },
  rows: [],
  nextKey: 0,
  // The subagents: `id` is that of the call that started them, and the `parent` of their rows;
  // `task` is their own
  agents: [],
  queued: [],
  working: false,
  startedAt: undefined,
  seconds: undefined,
  tokens: 0,
  context: undefined,
  // The answer that is being streamed: its message, the rows of its blocks, its characters
  stream: { blocks: {}, characters: 0 },
}

/**
 * Adds `[{ chat, time, message }]` to `[{ id, transcript }]`, each to its own chat or a new one.
 * `started` can name a chat that the new one takes the place of.
 * `closed` is the last message of a chat.
 */
export function addToChats(chats, messages) {
  const next = [...chats]
  for (const [id, added] of Map.groupBy(messages, ({ chat }) => chat)) {
    const own = next.findIndex((chat) => chat.id === id)
    if (added.at(-1).message.subtype === 'closed') {
      if (own !== -1) next.splice(own, 1)
      continue
    }
    const at = own === -1 ? next.findIndex((chat) => chat.id === added[0].message.replaces) : own
    const transcript = addMessages(next[own]?.transcript ?? EMPTY_TRANSCRIPT, added)
    next.splice(at === -1 ? next.length : at, 1, { id, transcript })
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
        const { cwd, model, claude_code_version: version } = message
        next.session = { ...next.session, cwd, model, version }
      } else {
        addAgent(next, message)
      }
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
    case 'result':
      addResult(next, time, message)
      break
  }
}

function addWeb(next, time, message) {
  if (message.subtype === 'started') next.session = message.session
  if (message.subtype === 'model') next.session = { ...next.session, model: message.model }
  if (message.subtype === 'queued') next.queued = message.prompts
  if (message.subtype === 'exited') {
    endTurn(next, time)
    for (const { id } of next.agents) stopTools(next, id)
    next.agents = next.agents.map((agent) => (agent.status === 'running' ? { ...agent, status: 'stopped' } : agent))
    push(next, { time, kind: 'error', text: message.error })
  }
}

function addAgent(next, { subtype, tool_use_id: id, task_id: task, description, subagent_type: type, status }) {
  if (subtype === 'task_started' && type) {
    next.agents = [...next.agents, { id, task, type, description, status: 'running' }]
    return
  }
  const change = {
    task_progress: { activity: description },
    task_notification: { status },
  }[subtype]
  if (!change) return
  next.agents = next.agents.map((agent) => (agent.id === id ? { ...agent, ...change } : agent))
  if (status) stopTools(next, id)
}

function addStream(next, time, event) {
  if (event.type === 'message_start') {
    next.stream = { id: event.message.id, blocks: {}, characters: 0 }
  }
  if (event.type === 'content_block_start') {
    const { type, id, name } = event.content_block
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

function addAssistant(next, time, { id, content, usage }, parent) {
  for (const block of content) {
    if (block.type === 'tool_use') {
      const { id, name, input } = block
      const known = update(next, (row) => row.id === id, () => ({ input }))
      if (!known) push(next, { time, kind: 'tool', id, name, input }, parent)
    } else if (parent || next.stream.id !== id) {
      push(next, { time, kind: block.type, text: block.text ?? block.thinking }, parent)
    }
  }
  if (usage && !parent) {
    next.context = usage.input_tokens + (usage.cache_read_input_tokens ?? 0)
      + (usage.cache_creation_input_tokens ?? 0) + usage.output_tokens
  }
}

function addUser(next, time, { message, tool_use_result: details }, parent) {
  const blocks = typeof message.content === 'string'
    ? [{ type: 'text', text: message.content }]
    : message.content
  for (const block of blocks) {
    if (block.type === 'tool_result') {
      const result = { text: resultText(block.content), failed: block.is_error, details }
      update(next, (row) => row.id === block.tool_use_id, () => ({ result }))
    } else if (block.type === 'text' && parent) {
      push(next, { time, kind: 'prompt', text: block.text }, parent)
    } else if (block.type === 'text') {
      if (block.text.startsWith('[Request interrupted by user')) {
        endTurn(next, time)
        push(next, { time, kind: 'interrupted', text: 'Interrupted' })
      } else {
        if (!next.working) Object.assign(next, { working: true, startedAt: time, tokens: 0 })
        push(next, { time, kind: 'prompt', text: block.text })
      }
    }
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
    push(next, { time, kind: 'error', text: result || errors?.join('\n') || 'The turn failed' })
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
