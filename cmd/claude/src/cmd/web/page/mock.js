// Stands in for the server until Claude Code is connected. It sends the messages Claude Code
// writes with `--output-format stream-json`, with made up content.

const CWD = '/work/binutils'
const MODEL = 'claude-opus-5-6'
const model = (value, resolvedModel, displayName, description, overflow) => (
  { value, resolvedModel, displayName, description, overflow })
const MODELS = [
  model('default', MODEL, 'Default (recommended)', 'Opus 5.6 · For complex work and everyday tasks'),
  model('opus', MODEL, 'Opus 5.6', 'For complex work and everyday tasks'),
  model('sonnet', 'claude-sonnet-5-6', 'Sonnet 5.6', 'Most efficient for simpler tasks'),
  model('fable', 'claude-fable-5-2', 'Fable 5.2', 'For your toughest challenges'),
  model('haiku', 'claude-haiku-5-5', 'Haiku 5.5', 'Fastest for quick answers'),
  model('claude-opus-5-5', 'claude-opus-5-5', 'Opus 5.5', 'For complex work and everyday tasks', true),
  model('claude-sonnet-5-5', 'claude-sonnet-5-5', 'Sonnet 5.5', 'Most efficient for simpler tasks', true),
  model('claude-fable-5-1', 'claude-fable-5-1', 'Fable 5.1', 'For your toughest challenges', true),
]
const SESSION = {
  cwd: CWD,
  branch: 'main',
  model: MODEL,
  models: MODELS,
  version: '2.1.358',
  window: 200000,
  commands: [
    { name: 'clear', description: 'Start a new conversation' },
    { name: 'code-review', description: 'Review the current diff for bugs' },
    { name: 'compact', description: 'Replace the conversation with a summary of it' },
    { name: 'context', description: 'Show what fills the context' },
    { name: 'cost', description: 'Show what this session cost' },
    { name: 'init', description: 'Write a CLAUDE.md for this codebase' },
    { name: 'model', description: 'Change the model' },
    { name: 'resume', description: 'Continue an older conversation' },
    { name: 'security-review', description: 'Review the current diff for security problems' },
    { name: 'simplify', description: 'Simplify the changed code' },
  ],
}

let nextId = 0
const id = (prefix) => `${prefix}_${nextId++}`

const started = (replaces) => ({ type: 'web', subtype: 'started', session: SESSION, replaces })
const queued = (prompts) => ({ type: 'web', subtype: 'queued', prompts })
const prompt = (text) => ({ type: 'user', message: { role: 'user', content: text } })
const assistant = (block, parent = null, messageId = id('msg')) => ({
  type: 'assistant',
  parent_tool_use_id: parent,
  message: {
    id: messageId,
    role: 'assistant',
    content: [block],
    usage: { input_tokens: 12, cache_read_input_tokens: 40100, output_tokens: 620 },
  },
})
const say = (text) => assistant({ type: 'text', text })
const think = (thinking) => assistant({ type: 'thinking', thinking })
const call = (toolId, name, input, parent) => assistant({ type: 'tool_use', id: toolId, name, input }, parent)
const toolResult = (toolId, content, details, failed = false, parent = null) => ({
  type: 'user',
  parent_tool_use_id: parent,
  message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: toolId, content, is_error: failed }] },
  tool_use_result: details,
})
const tool = (name, input, content, details, failed, parent) => {
  const toolId = id('toolu')
  return [call(toolId, name, input, parent), toolResult(toolId, content, details, failed, parent)]
}
const read = (path, count, parent) => {
  const content = Array.from({ length: count }, (_, at) => `${at + 1}\t// line ${at + 1}`).join('\n')
  return tool('Read', { file_path: `${CWD}/${path}` }, content, undefined, false, parent)
}
const agentStarted = (agent, type, description) => [
  call(agent, 'Agent', { description, subagent_type: type }),
  { type: 'system', subtype: 'task_started', tool_use_id: agent, task_id: agent.replace('toolu', 'agent'), subagent_type: type, description },
  {
    type: 'user',
    parent_tool_use_id: agent,
    message: { role: 'user', content: [{ type: 'text', text: `${description}. Report what you find in a few lines.` }] },
  },
]
const agentProgress = (agent, description) => ({
  type: 'system', subtype: 'task_progress', tool_use_id: agent, description,
})
const agentEnded = (agent, status) => ({
  type: 'system', subtype: 'task_notification', tool_use_id: agent, status,
})
const result = () => ({
  type: 'result', subtype: 'success', is_error: false, modelUsage: { [MODEL]: { contextWindow: SESSION.window } },
})
const failure = (...errors) => ({ type: 'result', subtype: 'error_during_execution', is_error: true, errors })

const TEST_OUTPUT = `running 9 tests
test tests::removes_a_folder ... ok
test tests::removes_a_file ... ok
test tests::keeps_a_mount ... ok
test tests::follows_no_links ... ok
test tests::removes_read_only_files ... FAILED

failures:

---- tests::removes_read_only_files stdout ----
Error: remove /tmp/.tmpQ3x/a

Caused by:
    Access is denied. (os error 5)

test result: FAILED. 8 passed; 1 failed; 0 ignored; finished in 0.04s`

function conversation() {
  const agent = id('toolu')
  const other = id('toolu')
  const todos = (...statuses) => ({
    todos: ['Clear the read-only flag', 'Add a test', 'Check the other callers']
      .map((content, at) => ({ content, status: statuses[at] })),
  })
  return [
    prompt('why does rrm fail on read-only files?'),
    think('The user asks about rrm. I should look at how it deletes files.\n\nOn Windows a file with the read-only attribute cannot be removed, so the flag may have to be cleared first.'),
    say("I'll look at how it deletes files."),
    ...read('cmd/rrm/src/main.rs', 212),
    ...tool('Bash', { command: 'cargo test -p rrm', description: 'Run the tests' }, TEST_OUTPUT, undefined, true),
    ...tool('Grep', { pattern: 'remove_file' }, 'cmd/rrm/src/main.rs\ncmd/rrm/src/walk.rs'),
    say('`rrm` removes files without clearing their **read-only** flag, which Windows refuses:\n\n```rust\nfs::remove_file(path)?;\n```\n\nShall I fix it?'),
    result(),
    prompt('yes, and add a test\nkeep it small'),
    ...tool('TodoWrite', todos('in_progress', 'pending', 'pending'), 'ok'),
    ...tool('Edit', { file_path: `${CWD}/cmd/rrm/src/main.rs` }, 'The file was updated', {
      structuredPatch: [{
        oldStart: 40, oldLines: 3, newStart: 40, newLines: 4,
        lines: [
          '   for path in files {',
          '-    fs::remove_file(path)?;',
          '+    clear_read_only(path)?;',
          '+    fs::remove_file(path).with_context(|| format!("remove {}", path.display()))?;',
          '   }',
        ],
      }],
    }),
    ...agentStarted(agent, 'Explore', 'Find other callers of remove_file'),
    ...agentStarted(other, 'general-purpose', 'Check how Windows treats read-only folders'),
    ...tool('Grep', { pattern: 'fs::remove_(file|dir)' }, 'cmd/rrm/src/walk.rs\nplatform/self_update/src/upgrade.rs', undefined, false, agent),
    ...read('cmd/rrm/src/walk.rs', 88, agent),
    assistant({ type: 'text', text: 'Only `walk.rs` has the same problem.' }, agent),
    agentEnded(agent, 'completed'),
    toolResult(agent, 'Only `walk.rs` has the same problem.'),
    ...tool('WebSearch', { query: 'windows read-only attribute folder delete' }, 'The service is not available', undefined, true, other),
    agentEnded(other, 'failed'),
    toolResult(other, 'The search failed, so this was not checked.', undefined, true),
    ...tool('Bash', { command: 'cargo test -p rrm 2>&1 | tail -1' }, 'test result: ok. 10 passed; 0 failed; 0 ignored; finished in 0.05s'),
    ...tool('TodoWrite', todos('completed', 'completed', 'completed'), 'ok'),
    say('Fixed. `rrm` now clears the read-only flag before it removes a file, in `main.rs` and `walk.rs`.\n\n- The new test fails without the fix.\n- I did not run it on Windows.'),
    result(),
  ]
}

function long() {
  const messages = []
  while (messages.length < 3500) {
    messages.push(
      prompt(`Question ${messages.length}`),
      ...read(`src/file_${messages.length}.rs`, 40),
      ...tool('Bash', { command: 'cargo test' }, TEST_OUTPUT),
      say('An answer with `code` that is long enough to wrap on a narrow window, as most answers are in practice.'),
      result(),
    )
  }
  return messages
}

/** Gives messages a time, 3 seconds apart, the last of them at `end`. */
const timed = (messages, end = Date.now()) => messages.map((message, at) => (
  { time: end - (messages.length - at) * 3000, message }))

/** One chat, which starts with the messages of `history`, and adds its new ones to it. */
function startChat(chat, history, onMessages, replaces) {
  let closed = false
  const waiting = []
  let turn
  const emit = (...messages) => {
    const time = Date.now()
    const added = messages.map((message) => ({ time, message }))
    history.push(...added)
    if (!closed) onMessages(added.map((entry) => ({ chat, ...entry })))
  }
  const sleep = (ms, signal) => new Promise((resolve, reject) => {
    signal.throwIfAborted()
    const timer = setTimeout(resolve, ms)
    signal.addEventListener('abort', () => {
      clearTimeout(timer)
      reject(signal.reason)
    }, { once: true })
  })

  /** Writes one block as Claude Code does: in parts, then as a whole. */
  const stream = async (type, text, signal) => {
    const messageId = id('msg')
    const event = (event) => ({ type: 'stream_event', parent_tool_use_id: null, event })
    const block = (text) => ({ type, [type]: text })
    emit(
      event({ type: 'message_start', message: { id: messageId } }),
      event({ type: 'content_block_start', index: 0, content_block: block('') }),
    )
    for (const part of text.match(/\s*\S+\s?/g)) {
      await sleep(40, signal)
      emit(event({ type: 'content_block_delta', index: 0, delta: { type: `${type}_delta`, [type]: part } }))
    }
    emit(
      assistant(block(text), null, messageId),
      event({ type: 'content_block_stop', index: 0 }),
      event({ type: 'message_delta', usage: { output_tokens: Math.round(text.length / 4) } }),
      event({ type: 'message_stop' }),
    )
  }

  const answer = async (signal) => {
    await sleep(500, signal)
    await stream('thinking', 'This is a mock, so there is nothing to think about. I run a command to show what that looks like.', signal)
    const toolId = id('toolu')
    emit(call(toolId, 'Bash', { command: 'git status --short' }))
    await sleep(2000, signal)
    emit(toolResult(toolId, ' M cmd/claude/src/main.rs\n?? cmd/claude/src/cmd/'))
    await stream('text', 'This answer is made up: Claude Code is **not connected** yet.\n\n```bash\nclaude web\n```\n\nPress `esc` while an answer is written to interrupt it, or send another prompt to queue it.', signal)
  }

  /** Starts a subagent in the background that reads `files` files. */
  const delegate = async (type, description, files, signal) => {
    const agent = id('toolu')
    emit(...agentStarted(agent, type, description), toolResult(agent, 'Started in the background'))
    try {
      for (let count = 1; count <= files; count++) {
        const path = `src/file_${count}.rs`
        const [started, ended] = read(path, 40 + count, agent)
        emit(started, agentProgress(agent, `Reading ${path}`))
        await sleep(1500, signal)
        emit(ended)
      }
      emit(assistant({ type: 'text', text: `I read ${files} files and found **nothing** to report.` }, agent))
      emit(agentEnded(agent, 'completed'))
    } catch (error) {
      emit(agentEnded(agent, 'stopped'))
      throw error
    }
  }

  const delegateAll = (signal) => Promise.all([
    delegate('Explore', 'List the crates and what they depend on', 4, signal),
    delegate('general-purpose', 'Look for missing error context', 200, signal),
    delegate('Explore', 'Compare the READMEs with the code', 300, signal),
  ])

  const run = async (text, forever) => {
    turn = new AbortController()
    const { signal } = turn
    emit(prompt(text))
    const agents = forever && delegateAll(signal)
    try {
      do await answer(signal)
      while (forever)
      emit(result())
    } catch (error) {
      if (!signal.aborted) throw error
      // They fail for the same reason
      if (agents) await agents.catch(() => {})
      emit(prompt('[Request interrupted by user]'), failure())
    }
    turn = undefined
    if (waiting.length) {
      const next = waiting.shift()
      emit(queued([...waiting]))
      run(next)
    }
  }

  const send = (text) => {
    if (turn) {
      waiting.push(text)
      emit(queued([...waiting]))
    } else {
      run(text)
    }
  }

  onMessages([{ time: Date.now(), message: started(replaces) }, ...history].map((entry) => ({ chat, ...entry })))
  const close = () => {
    onMessages([{ chat, time: Date.now(), message: { type: 'web', subtype: 'closed' } }])
    closed = true
    if (waiting.length) {
      waiting.length = 0
      emit(queued([]))
    }
    turn?.abort()
  }
  const setModel = (value) => {
    const { resolvedModel } = MODELS.find((model) => model.value === value)
    emit({ type: 'web', subtype: 'model', model: resolvedModel })
  }
  return { history, run, send, close, setModel, interrupt: () => turn?.abort() }
}

const crash = () => [
  prompt('now update the docs'),
  failure('API Error: 529 The service is overloaded. Try again later.'),
  prompt('try again'),
  call(id('toolu'), 'Bash', { command: 'sleep 60' }),
  { type: 'web', subtype: 'exited', error: 'Claude Code exited with status 1. The next prompt starts it again.\nError: out of memory' },
]
const short = (question) => [prompt(question), say('Done.'), result()]

const HOUR = 3600 * 1000
/** Older conversations, newest first. */
const PAST = [
  ['fix the port increment on macOS', 2, 'main', 41200],
  ['review the self-update crate', 26, 'feat/self-update', 12400],
  ['why does pi drop the last line of the log when a run ends while it is being followed', 71, 'main', 88100],
  ['add a test for archive paths', 75, 'main', 9300],
  ['update the Node.js version of dsh', 98, 'main', 15800],
  ['what does platform_exec do on Windows?', 99, 'main', 7100],
  ['split the readme of pi', 120, 'pi-docs', 33000],
  ['find unused dependencies', 145, 'main', 52600],
  ['make rrm refuse to delete a mount', 170, 'rrm-mounts', 61900],
  ['explain the release workflow', 193, 'main', 18200],
  ['rename the musl builds', 220, 'chore/musl', 24700],
  ['speed up cargo xfmt', 260, 'main', 47500],
  ['try another JSON parser', 300, 'main', 110300],
].map(([title, hours, branch, context], at) => ({
  id: `5e55${String(at).padStart(4, '0')}-0c1a-4d7e-9b2f-3a6d8e1f0b42`, title, time: Date.now() - hours * HOUR, branch, context,
}))

/** Calls `onMessages` with lists of `{ chat, time, message }`, now and whenever there are new ones. */
export function connect(onMessages) {
  const chats = new Map()
  let created = 0
  let older = PAST.map((conversation) => ({
    ...conversation,
    history: timed([prompt(conversation.title), ...read('README.md', 30), say('This is an older conversation. Your next prompt continues it.'), result()], conversation.time),
  }))
  const create = (messages = []) => {
    const chat = `job_${++created}`
    chats.set(chat, startChat(chat, timed(messages), onMessages))
    return chat
  }

  // The hash is lost on the way to the first chat, and a reload there has to show the same state
  if (location.hash || location.pathname === '/') sessionStorage.setItem('state', location.hash.slice(1))
  const state = sessionStorage.getItem('state') ?? ''
  addEventListener('hashchange', () => location.reload())
  const shown = { '': conversation, working: conversation, error: () => [...conversation(), ...crash()], long }[state]
  const first = chats.get(create(shown?.()))
  if (state === 'working') {
    first.run('now check the other crates', true)
    first.send('and then update the README')
  }
  if (state === '') {
    create(short('update the README of rrm'))
    chats.get(create()).run('review the whole repository', true)
  }
  if (state === 'tabs') {
    for (let count = 1; count < 20; count++) create(short(`chat ${count} with a title that is too long for its tab`))
  }
  if (state === 'menu') {
    setTimeout(() => {
      const box = document.querySelector('textarea')
      box.value = '/'
      box.dispatchEvent(new Event('input', { bubbles: true }))
    })
  }
  return {
    create: async () => create(),
    past: async () => older.filter(({ id }) => !chats.has(id)),
    /** Opens an older conversation, in the place of the chat `replaces`. Returns whether it exists. */
    resume: async (chat, replaces) => {
      const conversation = older.find(({ id }) => id === chat)
      if (conversation && !chats.has(chat)) {
        chats.delete(replaces)
        chats.set(chat, startChat(chat, conversation.history, onMessages, replaces))
      }
      return Boolean(conversation)
    },
    /** Stops a chat. It can be resumed, unless it is empty. */
    close: (chat) => {
      const { history, close } = chats.get(chat)
      chats.delete(chat)
      close()
      const title = history.find(({ message }) => message.type === 'user')?.message.message.content
      if (!title) return
      const known = older.find(({ id }) => id === chat)
      older = older.filter((conversation) => conversation !== known)
      older.unshift({ id: chat, branch: SESSION.branch, context: 40732, ...known, title, time: Date.now(), history })
    },
    send: (chat, text) => chats.get(chat).send(text),
    setModel: (chat, value) => chats.get(chat).setModel(value),
    interrupt: (chat) => chats.get(chat).interrupt(),
  }
}
