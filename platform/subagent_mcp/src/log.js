// Parses the log of a session: entries start with a UTC time, their other lines with two spaces.

export const EMPTY_LOG = { entries: [], pending: '' }

/** The log with `text` added to its end. An unfinished line stays in `pending`. */
export function addText(log, text) {
  const lines = (log.pending + text).split('\n')
  const pending = lines.pop()
  const entries = [...log.entries]
  for (const line of lines) addLine(entries, line)
  return { entries, pending }
}

/** The entries with the unfinished line, as text is streamed. */
export function shownEntries({ entries, pending }) {
  if (!pending) return entries
  const shown = [...entries]
  addLine(shown, pending)
  return shown
}

function addLine(entries, line) {
  const match = /^(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ) (.*)$/.exec(line)
  if (match) {
    entries.push({ time: match[1], ...entry(match[2]) })
    return
  }
  const last = entries.pop()
  // Replaced, not changed, so that only this entry is rendered again
  if (last) entries.push({ ...last, text: `${last.text}\n${line.replace(/^ {2}/, '')}` })
}

function entry(text) {
  for (const kind of ['text', 'thinking']) {
    const tag = `[${kind}] `
    if (text.startsWith(tag)) return { kind, text: text.slice(tag.length) }
  }
  if (text.startsWith('started by ')) return { kind: 'start', text }
  if (/^(model=|tokens: |summary:$)/.test(text)) return { kind: 'info', text }
  if (text === 'done') return { kind: 'done', text }
  if (text === 'aborted' || text.startsWith('failed: ')) return { kind: 'error', text }
  const end = text.indexOf(': ')
  if (end !== -1) return { kind: 'tool', tool: text.slice(0, end), text: text.slice(end + 2) }
  return { kind: text.endsWith(' failed') ? 'error' : 'other', text }
}

/**
 * The usage that was logged last, with the speed of its run over all of its time. `now` is the
 * time on the server while the session is running; the run's time counts up to it.
 */
export function lastUsage(entries, now) {
  const at = entries.findLastIndex(({ kind, text }) => kind === 'info' && /^(tokens: |summary:)/.test(text))
  const { time, text = '' } = entries[at] ?? {}
  const [, context, percent] = /context +(\d+)\S*( \(\d+%\))?/.exec(text) ?? []
  const startAt = entries.findLastIndex((entry) => entry.kind === 'start')
  const start = entries[startAt]?.time
  // The context is kept between runs, the speed isn't
  if (startAt > at) return { time: now && duration(seconds(start, now)), context, percent }
  const summary = /time +(\S+) total[^]* (\d+) tok\/s overall/.exec(text)
  if (summary) return { time: summary[1], speed: summary[2], context, percent }
  const output = /^tokens: (\d+) output/.exec(text)
  if (!start || !output) return { context, percent }
  return {
    time: duration(seconds(start, now ?? time)),
    speed: Math.floor(output[1] / Math.max(seconds(start, time), 1)),
    context,
    percent,
  }
}

function seconds(from, to) {
  return Math.max(Math.floor((new Date(to) - new Date(from)) / 1000), 0)
}

function duration(seconds) {
  if (seconds < 60) return `${seconds}s`
  if (seconds < 3600) return `${Math.floor(seconds / 60)}m${seconds % 60}s`
  return `${Math.floor(seconds / 3600)}h${Math.floor((seconds % 3600) / 60)}m`
}
