//! Reads the conversations Claude Code stores. No command of it prints them, and their format is
//! internal to it, so what isn't recognised is skipped.

use std::collections::HashMap;
use std::collections::HashSet;
use std::env;
use std::fs;
use std::fs::File;
use std::io;
use std::io::BufReader;
use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;
use std::path::Path;
use std::path::PathBuf;
use std::time::SystemTime;

use anyhow::Context;
use jiff::Timestamp;
use platform_rpc as rpc;
use serde_json::Value;
use serde_json::json;
use uuid::Uuid;

use super::chats::millis;
use super::chats::trim;

const MAX_LISTED: usize = 200;
/// How much of each end of a conversation is read to list it.
const END: u64 = 256 * 1024;
const MAX_TITLE: usize = 300;
/// Claude Code shortens longer folder names in a way of its own.
const MAX_SLUG: usize = 200;

/// The folder in which Claude Code stores the conversations of `cwd`.
pub fn history_dir(cwd: &Path) -> anyhow::Result<PathBuf> {
  let config = match env::var_os("CLAUDE_CONFIG_DIR") {
    Some(dir) => PathBuf::from(dir),
    None => env::home_dir()
      .context("find the home folder")?
      .join(".claude"),
  };
  Ok(config.join("projects").join(slug(cwd)?))
}

fn slug(cwd: &Path) -> anyhow::Result<String> {
  let slug: String = cwd
    .to_string_lossy()
    .encode_utf16()
    .map(|unit| match u8::try_from(unit) {
      Ok(byte) if byte.is_ascii_alphanumeric() => char::from(byte),
      _ => '-',
    })
    .collect();
  anyhow::ensure!(
    slug.len() <= MAX_SLUG,
    "the path of this folder is too long to find its conversations"
  );
  Ok(slug)
}

/// The stored conversation with an id, if there is one.
pub fn conversation(
  dir: &Path,
  id: &str,
) -> Option<PathBuf> {
  // The id comes from the browser, and becomes part of a path
  Uuid::parse_str(id)
    .ok()
    .filter(|uuid| uuid.to_string() == id)
    .map(|uuid| dir.join(format!("{uuid}.jsonl")))
    .filter(|path| path.is_file())
}

/// What the page lists of the conversations, newest first.
pub fn conversations(dir: &Path) -> anyhow::Result<Vec<Value>> {
  let entries = match fs::read_dir(dir) {
    Ok(entries) => entries,
    Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
    Err(error) => return Err(error).with_context(|| format!("read {}", dir.display())),
  };
  let mut found = Vec::new();
  for entry in entries {
    let entry = entry.with_context(|| format!("read {}", dir.display()))?;
    let name = entry.file_name();
    let id = name.to_str().and_then(|name| name.strip_suffix(".jsonl"));
    let Some(path) = id.and_then(|id| conversation(dir, id)) else {
      continue;
    };
    let modified = entry
      .metadata()
      .and_then(|metadata| metadata.modified())
      .with_context(|| format!("read {}", path.display()))?;
    found.push((modified, id.unwrap_or_default().to_owned(), path));
  }
  found.sort_by_key(|(modified, ..)| std::cmp::Reverse(*modified));
  let mut listed = Vec::new();
  for (modified, id, path) in found.into_iter().take(MAX_LISTED) {
    let summary =
      summary(&id, modified, &path).with_context(|| format!("read {}", path.display()))?;
    listed.extend(summary);
  }
  Ok(listed)
}

/// Nothing for a conversation without a prompt.
fn summary(
  id: &str,
  modified: SystemTime,
  path: &Path,
) -> anyhow::Result<Option<Value>> {
  let mut file = File::open(path)?;
  let length = file.metadata()?.len();
  let Some(title) = first_prompt(&file)? else {
    return Ok(None);
  };
  file.seek(SeekFrom::Start(length.saturating_sub(END)))?;
  let last = records(file)?;
  let main = || last.iter().rev().filter(|record| is_main(record));
  Ok(Some(json!({
    "id": id,
    "title": title.chars().take(MAX_TITLE).collect::<String>(),
    "time": millis(modified),
    "branch": main().find_map(|record| record["gitBranch"].as_str()),
    "context": main().find_map(context),
  })))
}

/// The first prompt, if it starts in the part that is read. With files it can be longer.
fn first_prompt(file: &File) -> io::Result<Option<String>> {
  let mut reader = BufReader::new(file);
  let mut buf = Vec::new();
  let mut end = 0;
  while end < END
    && let Some(line) = rpc::read_line(&mut reader, &mut buf)?
  {
    end = end.saturating_add(u64::try_from(line.len()).unwrap_or(u64::MAX));
    let found = rpc::parse(line).ok().and_then(|record| prompt(&record));
    if found.is_some() {
      return Ok(found);
    }
  }
  Ok(None)
}

/// The tokens the conversation had after an answer.
fn context(record: &Value) -> Option<u64> {
  let message = &record["message"];
  if record["type"] != "assistant" || message["model"] == "<synthetic>" {
    return None;
  }
  let usage = message["usage"].as_object()?;
  let mut tokens: u64 = 0;
  for name in [
    "input_tokens",
    "cache_read_input_tokens",
    "cache_creation_input_tokens",
    "output_tokens",
  ] {
    let count = usage.get(name).and_then(Value::as_u64).unwrap_or_default();
    tokens = tokens.checked_add(count)?;
  }
  Some(tokens)
}

/// The record a prompt follows, which is none for the first one.
pub fn before(
  path: &Path,
  prompt_id: &str,
) -> anyhow::Result<Option<String>> {
  let records = stored(path)?;
  let record = records
    .iter()
    .find(|record| id(record) == Some(prompt_id) && prompt(record).is_some())
    .context("Claude Code has not stored this prompt")?;
  Ok(record["parentUuid"].as_str().map(str::to_owned))
}

/// The id a prompt was sent with. One that was queued can be stored with another one.
fn id(record: &Value) -> Option<&str> {
  record["attachment"]["source_uuid"]
    .as_str()
    .or_else(|| record["uuid"].as_str())
}

fn stored(path: &Path) -> anyhow::Result<Vec<Value>> {
  let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
  records(file).with_context(|| format!("read {}", path.display()))
}

/// The messages of a conversation with their times, as the chat they are resumed in shows them.
/// They end with the record `until`, if there is one.
pub fn messages(
  path: &Path,
  until: Option<&str>,
) -> anyhow::Result<Vec<(u64, Value)>> {
  let mut records = stored(path)?;
  if let Some(until) = until {
    let last = records
      .iter()
      .position(|record| record["uuid"] == until)
      .context("the conversation has changed")?;
    records.truncate(last.saturating_add(1));
  }
  let shown = current_branch(&records);
  let mut messages = Vec::new();
  let mut time = 0;
  for (at, record) in records.iter().enumerate() {
    if !shown.contains(&at) {
      continue;
    }
    let Some(message) = message(record) else {
      continue;
    };
    // The ends of turns aren't stored
    if message["type"] == "web" {
      messages.push((time, turn_end()));
    }
    time = written_at(record).unwrap_or(time);
    messages.push((time, message));
  }
  messages.push((time, turn_end()));
  for (started, subagent) in subagents(&path.with_extension("").join("subagents"))? {
    if until.is_none() || started <= time {
      messages.extend(subagent);
    }
  }
  // Those of Pi are in the conversation itself
  messages.push((time, json!({"type": "web", "subtype": "subagent_closed"})));
  Ok(messages)
}

fn written_at(record: &Value) -> Option<u64> {
  let time: Timestamp = record["timestamp"].as_str()?.parse().ok()?;
  u64::try_from(time.as_millisecond()).ok()
}

/// When a subagent started, and its messages as Claude Code writes them while it runs.
type Subagent = (u64, Vec<(u64, Value)>);

/// The subagents in a folder, oldest first.
fn subagents(dir: &Path) -> anyhow::Result<Vec<Subagent>> {
  let entries = match fs::read_dir(dir) {
    Ok(entries) => entries,
    Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
    Err(error) => return Err(error).with_context(|| format!("read {}", dir.display())),
  };
  let mut found = Vec::new();
  for entry in entries {
    let entry = entry.with_context(|| format!("read {}", dir.display()))?;
    let name = entry.file_name();
    let task = name
      .to_str()
      .and_then(|name| name.strip_prefix("agent-")?.strip_suffix(".meta.json"));
    let Some(task) = task else {
      continue;
    };
    let transcript = dir.join(format!("agent-{task}.jsonl"));
    if !transcript.is_file() {
      continue;
    }
    let path = entry.path();
    let meta = fs::read(&path).with_context(|| format!("read {}", path.display()))?;
    let Ok(meta) = serde_json::from_slice::<Value>(&meta) else {
      continue;
    };
    let records = File::open(&transcript)
      .and_then(records)
      .with_context(|| format!("read {}", transcript.display()))?;
    found.extend(subagent(task, &meta, &records));
  }
  found.sort_by_key(|(started, _)| *started);
  Ok(found)
}

/// Nothing for a subagent without a prompt.
fn subagent(
  task: &str,
  meta: &Value,
  records: &[Value],
) -> Option<Subagent> {
  let call = meta["toolUseId"].as_str()?;
  let (started, prompt) = records.iter().find_map(|record| {
    let asked = record["type"] == "user" && record["isMeta"] != true;
    let prompt = text(&record["message"]["content"]).filter(|_| asked)?;
    Some((written_at(record)?, prompt))
  })?;
  let mut messages = vec![(
    started,
    json!({
      "type": "system", "subtype": "task_started", "tool_use_id": call, "task_id": task,
      "subagent_type": meta["agentType"], "description": meta["description"], "prompt": prompt,
    }),
  )];
  let mut time = started;
  for record in records {
    if is_interruption(record) {
      continue;
    }
    let Some(mut message) = message(record) else {
      continue;
    };
    message["parent_tool_use_id"] = json!(call);
    time = written_at(record).unwrap_or(time);
    messages.push((time, message));
  }
  let status = if meta["finished"] == true {
    "completed"
  } else {
    "stopped"
  };
  messages.push((
    time,
    json!({"type": "system", "subtype": "task_notification", "task_id": task, "status": status}),
  ));
  Some((started, messages))
}

fn turn_end() -> Value {
  json!({"type": "result", "is_error": false})
}

fn message(record: &Value) -> Option<Value> {
  if let Some(text) = prompt(record) {
    return Some(json!({
      "type": "web", "subtype": "prompt", "uuid": id(record), "text": text, "files": files(record),
    }));
  }
  match record["type"].as_str()? {
    "assistant" => Some(json!({"type": "assistant", "message": record["message"]})),
    "user" if has_result(record) || is_interruption(record) => trim(json!({
      "type": "user",
      "message": record["message"],
      "tool_use_result": record["toolUseResult"],
    })),
    "system" if record["subtype"] == "compact_boundary" => {
      Some(json!({"type": "system", "subtype": "compact_boundary"}))
    }
    _ => None,
  }
}

/// The records of the conversation as it is now, without the turns that were rewound. They are
/// those from which the last one follows.
fn current_branch(records: &[Value]) -> HashSet<usize> {
  let mut ids = HashMap::new();
  for (at, record) in records.iter().enumerate() {
    if let Some(id) = record["uuid"].as_str() {
      ids.insert(id, at);
    }
  }
  let before = |end: usize| {
    (0..end).rev().find(|at| {
      records
        .get(*at)
        .is_some_and(|record| record["uuid"].is_string() && is_main(record))
    })
  };
  let mut shown = HashSet::new();
  let mut next = before(records.len());
  while let Some(at) = next
    && shown.insert(at)
  {
    let parent = records.get(at).and_then(|record| {
      record["parentUuid"]
        .as_str()
        .or_else(|| record["logicalParentUuid"].as_str())
    });
    next = parent.and_then(|parent| ids.get(parent).copied().or_else(|| before(at)));
  }

  // Only one of several calls made at once, and of their results, is in that line
  let mut answers = HashSet::new();
  for (at, record) in records.iter().enumerate() {
    if shown.contains(&at) && record["type"] == "assistant" {
      answers.extend(record["message"]["id"].as_str());
    }
  }
  for (at, record) in records.iter().enumerate() {
    let id = record["message"]["id"].as_str();
    if record["type"] == "assistant" && id.is_some_and(|id| answers.contains(id)) {
      shown.insert(at);
    }
  }
  for (at, record) in records.iter().enumerate() {
    let parent = record["parentUuid"]
      .as_str()
      .and_then(|parent| ids.get(parent));
    if has_result(record) && parent.is_some_and(|parent| shown.contains(parent)) {
      shown.insert(at);
    }
  }
  shown
}

/// Whether a record is part of the conversation with Claude, not with a subagent.
fn is_main(record: &Value) -> bool {
  record["isSidechain"] != true
}

fn has_result(record: &Value) -> bool {
  record["message"]["content"]
    .as_array()
    .is_some_and(|blocks| blocks.iter().any(|block| block["type"] == "tool_result"))
}

fn is_interruption(record: &Value) -> bool {
  text(&record["message"]["content"])
    .is_some_and(|text| text.starts_with("[Request interrupted by user"))
}

/// The blocks of the images and texts that were sent with a prompt.
fn files(record: &Value) -> Vec<&Value> {
  let mut files = Vec::new();
  for content in [
    &record["message"]["content"],
    &record["attachment"]["prompt"],
  ] {
    for block in content.as_array().into_iter().flatten() {
      let source = &block["source"]["type"];
      if (block["type"] == "image" && source == "base64")
        || (block["type"] == "document" && source == "text")
      {
        files.push(block);
      }
    }
  }
  files
}

/// What the user wrote, if the record is a prompt. Nothing but files is an empty text.
fn prompt(record: &Value) -> Option<String> {
  let attachment = &record["attachment"];
  let (origin, content) = if record["type"] == "user" {
    (&record["origin"], &record["message"]["content"])
  } else if attachment["type"] == "queued_command" && attachment["commandMode"] == "prompt" {
    (&attachment["origin"], &attachment["prompt"])
  } else {
    return None;
  };
  let from_user = origin["kind"].as_str().is_none_or(|kind| kind == "human");
  if !from_user
    || !is_main(record)
    || record["isMeta"] == true
    || record["isCompactSummary"] == true
    || is_interruption(record)
  {
    return None;
  }
  let text = text(content).or_else(|| (!files(record).is_empty()).then_some(""))?;
  if let Some(name) = tag(text, "command-name") {
    let args = tag(text, "command-args").unwrap_or_default();
    return Some(format!("{name} {args}").trim_end().to_owned());
  }
  let internal = [
    "<local-command-",
    "<task-notification>",
    "<system-reminder>",
  ];
  (!internal.iter().any(|tag| text.starts_with(tag))).then(|| text.to_owned())
}

fn text(content: &Value) -> Option<&str> {
  content.as_str().or_else(|| {
    content
      .as_array()?
      .iter()
      .find_map(|block| block["text"].as_str())
  })
}

fn tag<'a>(
  text: &'a str,
  name: &str,
) -> Option<&'a str> {
  let (_, rest) = text.split_once(&format!("<{name}>"))?;
  Some(rest.split_once(&format!("</{name}>"))?.0.trim())
}

/// The lines that are complete JSON, as the first and the last can be cut off.
fn records(file: impl Read) -> io::Result<Vec<Value>> {
  let mut reader = BufReader::new(file);
  let mut buf = Vec::new();
  let mut records = Vec::new();
  while let Some(line) = rpc::read_line(&mut reader, &mut buf)? {
    records.extend(rpc::parse(line).ok());
  }
  Ok(records)
}

#[cfg(test)]
mod tests {
  use super::*;

  const ID: &str = "3f33048b-20ca-4a83-892b-826ac9030093";

  fn store(
    dir: &Path,
    records: &[Value],
  ) -> anyhow::Result<PathBuf> {
    let path = dir.join(format!("{ID}.jsonl"));
    let lines: Vec<String> = records.iter().map(Value::to_string).collect();
    fs::write(&path, lines.join("\n"))?;
    Ok(path)
  }

  fn user(
    id: &str,
    parent: Option<&str>,
    content: &Value,
  ) -> Value {
    json!({
      "type": "user", "uuid": id, "parentUuid": parent, "timestamp": "2027-01-02T07:45:55.838Z",
      "gitBranch": "main", "message": {"role": "user", "content": content},
    })
  }

  fn call(
    id: &str,
    parent: &str,
    answer: &str,
  ) -> Value {
    json!({
      "type": "assistant", "uuid": id, "parentUuid": parent,
      "message": {
        "id": answer, "content": [{"type": "tool_use", "id": id}],
        "usage": {"input_tokens": 1, "cache_read_input_tokens": 20, "output_tokens": 300},
      },
    })
  }

  fn result(
    id: &str,
    parent: &str,
  ) -> Value {
    user(
      id,
      Some(parent),
      &json!([{"type": "tool_result", "tool_use_id": parent}]),
    )
  }

  #[test]
  fn names_the_folder_as_claude_code_does() -> anyhow::Result<()> {
    assert_eq!(slug(Path::new("/tmp/a_b.c/é😀1"))?, "-tmp-a-b-c----1");
    assert!(slug(Path::new(&"a".repeat(201))).is_err());
    Ok(())
  }

  #[test]
  fn finds_only_conversations_by_id() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    store(dir.path(), &[])?;
    fs::write(dir.path().join("other.jsonl"), "")?;
    assert!(conversation(dir.path(), ID).is_some());
    for id in [
      "other",
      "../other",
      &ID.to_uppercase(),
      "00000000-0000-0000-0000-000000000000",
    ] {
      assert!(conversation(dir.path(), id).is_none(), "{id}");
    }
    Ok(())
  }

  #[test]
  fn lists_conversations_with_a_prompt() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let none: [Value; 0] = [];
    assert_eq!(conversations(&dir.path().join("none"))?, none);
    store(dir.path(), &[json!({"type": "session-owner"})])?;
    assert_eq!(conversations(dir.path())?, none);
    let mut meta = user("0", None, &json!("<local-command-caveat>"));
    meta["isMeta"] = json!(true);
    let mut side = call("s", "b", "m2");
    side["isSidechain"] = json!(true);
    side["message"]["usage"]["input_tokens"] = json!(5000);
    store(
      dir.path(),
      &[
        meta,
        user("a", Some("0"), &json!("fix it")),
        call("b", "a", "m"),
        side,
      ],
    )?;
    let listed = conversations(dir.path())?;
    let [conversation] = &listed[..] else {
      anyhow::bail!("{listed:?}");
    };
    assert_eq!(conversation["id"], ID);
    assert_eq!(conversation["title"], "fix it");
    assert_eq!(conversation["branch"], "main");
    assert_eq!(conversation["context"], 321);
    Ok(())
  }

  #[test]
  fn reads_prompts_with_files() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let source = json!({"type": "base64", "media_type": "image/png", "data": "A".repeat(300_000)});
    let image = json!({"type": "image", "source": source});
    let note = json!({
      "type": "document", "title": "a.md",
      "source": {"type": "text", "media_type": "text/plain", "data": "# A"},
    });
    let path = store(
      dir.path(),
      &[
        user(
          "a",
          None,
          &json!([image, {"type": "text", "text": "what is this?"}]),
        ),
        user("b", Some("a"), &json!([note])),
      ],
    )?;
    let listed = conversations(dir.path())?;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["title"], "what is this?");
    let messages = messages(&path, None)?;
    let prompts: Vec<_> = messages
      .iter()
      .filter(|(_, message)| message["subtype"] == "prompt")
      .map(|(_, message)| (message["text"].as_str(), &message["files"]))
      .collect();
    assert_eq!(
      prompts,
      [
        (Some("what is this?"), &json!([image])),
        (Some(""), &json!([note]))
      ]
    );
    Ok(())
  }

  #[test]
  fn reads_the_current_branch_with_calls_made_at_once() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = store(
      dir.path(),
      &[
        user("a", None, &json!("rewound")),
        user("b", None, &json!([{"type": "text", "text": "kept"}])),
        call("c", "b", "m"),
        call("d", "c", "m"),
        result("e", "c"),
        result("f", "d"),
        json!({
          "type": "attachment", "uuid": "g", "parentUuid": "f",
          "attachment": {"type": "queued_command", "commandMode": "prompt", "prompt": "queued"},
        }),
        user(
          "h",
          Some("g"),
          &json!("<command-name>/init</command-name><command-args>x</command-args>"),
        ),
      ],
    )?;
    let messages = messages(&path, None)?;
    let mut shown = Vec::new();
    for (time, message) in &messages {
      let text = message["text"]
        .as_str()
        .or_else(|| message["message"]["content"][0]["type"].as_str());
      if let Some(text) = text {
        assert_eq!(*time, 1_798_875_955_838, "{text}");
        shown.push(text);
      }
    }
    let calls = ["tool_use", "tool_use", "tool_result", "tool_result"];
    assert_eq!(
      shown,
      [&["kept"], &calls[..], &["queued", "/init x"]].concat()
    );
    Ok(())
  }

  #[test]
  fn ends_before_a_prompt() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = store(
      dir.path(),
      &[
        user("a", None, &json!("first")),
        user("b", Some("a"), &json!("rewound")),
        call("c", "a", "m"),
        result("d", "c"),
        json!({
          "type": "attachment", "uuid": "e", "parentUuid": "d",
          "attachment": {
            "type": "queued_command", "commandMode": "prompt", "prompt": "queued", "source_uuid": "q",
          },
        }),
        user("f", Some("e"), &json!("last")),
      ],
    )?;
    let prompts = |until: Option<&str>| -> anyhow::Result<Vec<Value>> {
      let messages = messages(&path, until)?.into_iter();
      let prompts = messages.filter(|(_, message)| message["subtype"] == "prompt");
      Ok(
        prompts
          .map(|(_, message)| message["uuid"].clone())
          .collect(),
      )
    };
    assert_eq!(prompts(None)?, ["a", "q", "f"]);
    assert_eq!(before(&path, "a")?, None);
    for (prompt, until, kept) in [("q", "d", &["a"][..]), ("f", "e", &["a", "q"])] {
      assert_eq!(before(&path, prompt)?.as_deref(), Some(until));
      assert_eq!(prompts(Some(until))?, kept);
    }
    assert!(before(&path, "d").is_err());
    assert!(prompts(Some("x")).is_err());
    Ok(())
  }

  #[test]
  fn reads_the_subagents_as_closed() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = store(dir.path(), &[user("a", None, &json!("hi"))])?;
    let folder = dir.path().join(ID).join("subagents");
    fs::create_dir_all(&folder)?;
    let add = |task: &str, meta: &Value, start: &str| -> anyhow::Result<()> {
      let mut reminder = user("r", None, &json!("<system-reminder>"));
      reminder["isMeta"] = json!(true);
      let mut asked = user("p", None, &json!(format!("do {task}")));
      asked["timestamp"] = json!(start);
      let mut records = [
        reminder,
        asked,
        call("c", "p", "m"),
        result("r", "c"),
        user(
          "i",
          None,
          &json!([{"type": "text", "text": "[Request interrupted by user]"}]),
        ),
      ];
      for record in &mut records {
        record["isSidechain"] = json!(true);
      }
      let lines: Vec<String> = records.iter().map(Value::to_string).collect();
      fs::write(folder.join(format!("agent-{task}.jsonl")), lines.join("\n"))?;
      fs::write(
        folder.join(format!("agent-{task}.meta.json")),
        meta.to_string(),
      )?;
      Ok(())
    };
    add(
      "late",
      &json!({"toolUseId": "t2", "agentType": "Explore", "description": "look"}),
      "2027-01-02T09:00:00Z",
    )?;
    add(
      "early",
      &json!({"toolUseId": "t1", "finished": true}),
      "2027-01-02T08:00:00Z",
    )?;
    fs::write(folder.join("agent-none.meta.json"), "{}")?;
    fs::write(folder.join("agent-bad.jsonl"), "")?;
    fs::write(folder.join("agent-bad.meta.json"), "{")?;

    assert_eq!(super::messages(&path, Some("a"))?.len(), 4);
    let messages = messages(&path, None)?;
    let shown: Vec<String> = messages
      .iter()
      .skip(3)
      .map(|(_, message)| {
        let of = message["task_id"]
          .as_str()
          .or_else(|| message["parent_tool_use_id"].as_str());
        let what = ["status", "prompt", "subtype", "type"]
          .iter()
          .find_map(|name| message[name].as_str());
        format!("{} {}", of.unwrap_or_default(), what.unwrap_or_default())
      })
      .collect();
    assert_eq!(
      shown,
      [
        "early do early",
        "t1 assistant",
        "t1 user",
        "early completed",
        "late do late",
        "t2 assistant",
        "t2 user",
        "late stopped",
        " subagent_closed",
      ]
    );
    Ok(())
  }
}
