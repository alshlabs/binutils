use std::cmp::Reverse;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::time::SystemTime;

use platform_subagent_mcp::RunFailure;
use platform_subagent_mcp::RunInput;
use platform_subagent_mcp::SessionLock;
use platform_subagent_mcp::check_fixed;
use platform_subagent_mcp::create_session_dir;
use platform_subagent_mcp::lock_session;
use platform_subagent_mcp::read_session_meta;
use platform_subagent_mcp::remove_session_dir;
use platform_subagent_mcp::resolve_cwd;
use platform_subagent_mcp::short_text;
use platform_subagent_mcp::tool_error;
use platform_subagent_mcp::tool_text;
use platform_subagent_mcp::valid_session_id;
use platform_subagent_mcp::write_session_meta;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use serde_json::json;

use crate::agent::Agent;

const LIST_LIMIT: usize = 20;

#[derive(Debug, Serialize, Deserialize)]
pub struct SessionMeta {
  /// The command that starts the agent, as another agent can't continue the session.
  pub agent: Vec<String>,
  /// The agent's own ID; none until the first run has sent its prompt.
  pub agent_session: Option<String>,
  pub cwd: String,
  pub model: Option<String>,
  pub read_only: bool,
  pub label: String,
}

#[derive(Debug)]
pub struct Session {
  pub id: String,
  pub meta: SessionMeta,
  pub dir: PathBuf,
  created: bool,
  _lock: SessionLock,
}

impl Session {
  pub fn open(
    agent: &Agent,
    input: &RunInput,
  ) -> Result<Session, String> {
    match input.session_id.as_deref() {
      Some(id) => resume(agent, input, id),
      None => create(agent, input),
    }
  }

  /// Ends a run. `prompted` is the agent's ID of the session if the prompt was sent and the
  /// session can be resumed. Returns the ID to continue with.
  pub fn finish(
    mut self,
    prompted: Option<String>,
  ) -> Option<String> {
    if prompted.is_none() && self.created {
      remove_session_dir(&self.dir);
      return None;
    }
    if prompted.is_some() {
      self.meta.agent_session = prompted;
      // Its modification time is when the session was last used
      if let Err(error) = write_session_meta(&self.dir, &self.meta) {
        eprintln!("acp-subagent-mcp: save session {}: {error:#}", self.id);
      }
    }
    Some(self.id)
  }
}

fn create(
  agent: &Agent,
  input: &RunInput,
) -> Result<Session, String> {
  let cwd = resolve_cwd(input.cwd.clone()).map_err(|failure| match failure {
    RunFailure::Aborted => "aborted".to_owned(),
    RunFailure::Message(error) => error,
  })?;
  let meta = SessionMeta {
    agent: agent.command.clone(),
    agent_session: None,
    cwd: cwd.to_string_lossy().into_owned(),
    model: input.model.clone().or_else(|| agent.model.clone()),
    read_only: input.read_only.unwrap_or(false),
    label: short_text(&input.prompt),
  };
  let (id, dir) = create_session_dir(&agent.sessions_dir)
    .map_err(|error| format!("create session: {error:#}"))?;
  let locked = lock_session(&dir, &id).and_then(|lock| {
    write_session_meta(&dir, &meta)
      .map(|()| lock)
      .map_err(|error| format!("create session: {error:#}"))
  });
  match locked {
    Ok(lock) => Ok(Session {
      id,
      meta,
      dir,
      created: true,
      _lock: lock,
    }),
    Err(error) => {
      remove_session_dir(&dir);
      Err(error)
    }
  }
}

fn resume(
  agent: &Agent,
  input: &RunInput,
  id: &str,
) -> Result<Session, String> {
  let dir = agent.sessions_dir.join(id);
  if !valid_session_id(id) || !dir.is_dir() {
    return Err(format!("session {id} not found"));
  }
  let lock = lock_session(&dir, id)?;
  let meta: SessionMeta =
    read_session_meta(&dir).map_err(|error| format!("session {id}: {error:#}"))?;
  if meta.agent != agent.command {
    return Err(format!("session {id} belongs to another agent command"));
  }
  if meta.agent_session.is_none() {
    return Err(format!("session {id} has no saved conversation"));
  }
  check_fixed(id, input, &meta.cwd, meta.read_only, meta.model.as_deref())?;
  Ok(Session {
    id: id.to_owned(),
    meta,
    dir,
    created: false,
    _lock: lock,
  })
}

/// The `list_sessions` result: the sessions of this agent that can be continued.
pub fn list(agent: &Agent) -> Value {
  let entries = match fs::read_dir(&agent.sessions_dir) {
    Ok(entries) => entries,
    Err(error) if error.kind() == io::ErrorKind::NotFound => return tool_text("No sessions."),
    Err(error) => return tool_error(&format!("list sessions: {error}")),
  };
  let now = SystemTime::now();
  let mut sessions = Vec::new();
  for entry in entries {
    let session = entry
      .map_err(anyhow::Error::from)
      .and_then(|entry| read_entry(&entry, now));
    match session {
      Ok((meta, id, modified, age)) if meta.agent == agent.command => {
        if meta.agent_session.is_some() {
          sessions.push((
            modified,
            json!({
              "session_id": id,
              "label": meta.label,
              "cwd": meta.cwd,
              "model": meta.model,
              "read_only": meta.read_only,
              "last_used_secs_ago": age,
            }),
          ));
        }
      }
      Ok(_) => {}
      Err(error) => eprintln!("acp-subagent-mcp: skip a session: {error:#}"),
    }
  }
  sessions.sort_by_key(|session| Reverse(session.0));
  sessions.truncate(LIST_LIMIT);
  let sessions: Vec<Value> = sessions.into_iter().map(|(_, session)| session).collect();
  match serde_json::to_string_pretty(&sessions) {
    Ok(text) => tool_text(&text),
    Err(error) => tool_error(&format!("list sessions: {error}")),
  }
}

fn read_entry(
  entry: &fs::DirEntry,
  now: SystemTime,
) -> anyhow::Result<(SessionMeta, String, SystemTime, u64)> {
  let id = entry.file_name().to_string_lossy().into_owned();
  let meta = read_session_meta(&entry.path())?;
  let modified = entry.path().join("meta.json").metadata()?.modified()?;
  let age = now.duration_since(modified).map_or(0, |age| age.as_secs());
  Ok((meta, id, modified, age))
}

#[cfg(test)]
mod tests {
  use super::*;

  fn agent(dir: &tempfile::TempDir) -> Agent {
    Agent {
      command: vec!["agent".to_owned(), "acp".to_owned()],
      model: Some("p/m".to_owned()),
      sessions_dir: dir.path().join("sessions"),
    }
  }

  fn input(
    dir: &tempfile::TempDir,
    session_id: Option<&str>,
  ) -> RunInput {
    RunInput {
      prompt: "do it".to_owned(),
      cwd: Some(dir.path().to_string_lossy().into_owned()),
      session_id: session_id.map(str::to_owned),
      ..RunInput::default()
    }
  }

  #[test]
  fn keeps_a_session_that_can_be_continued() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let agent = agent(&dir);
    let session = Session::open(&agent, &input(&dir, None)).map_err(anyhow::Error::msg)?;
    let id = session.id.clone();
    let busy = Session::open(&agent, &input(&dir, Some(&id)));
    assert_eq!(busy.err(), Some(format!("session {id} is busy")));
    assert_eq!(session.finish(Some("theirs".to_owned())), Some(id.clone()));

    let resumed = Session::open(&agent, &input(&dir, Some(&id))).map_err(anyhow::Error::msg)?;
    assert_eq!(resumed.meta.agent_session.as_deref(), Some("theirs"));
    assert_eq!(resumed.meta.model.as_deref(), Some("p/m"));
    assert_eq!(resumed.finish(None), Some(id.clone()));
    assert!(list(&agent).to_string().contains(&id));

    let mut other = input(&dir, Some(&id));
    other.model = Some("p/other".to_owned());
    let error = Session::open(&agent, &other).err().unwrap_or_default();
    assert!(error.contains("stored p/m, given p/other"), "{error}");

    let other = Agent {
      command: vec!["other".to_owned()],
      ..agent
    };
    let error = Session::open(&other, &input(&dir, Some(&id))).err();
    assert_eq!(
      error,
      Some(format!("session {id} belongs to another agent command"))
    );
    assert!(!list(&other).to_string().contains(&id));
    Ok(())
  }

  #[test]
  fn removes_a_new_session_that_cannot_be_continued() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let agent = agent(&dir);
    let session = Session::open(&agent, &input(&dir, None)).map_err(anyhow::Error::msg)?;
    assert_eq!(session.finish(None), None);
    assert_eq!(fs::read_dir(&agent.sessions_dir)?.count(), 0);
    let error = Session::open(&agent, &input(&dir, Some("gone"))).err();
    assert_eq!(error, Some("session gone not found".to_owned()));
    Ok(())
  }
}
