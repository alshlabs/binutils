use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;

use git2::Patch;
use git2::Repository;

#[derive(Debug, Clone)]
pub struct FileChange {
  pub path: PathBuf,
  pub status: ChangeStatus,
  pub diff: FileDiff,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeStatus {
  Added,
  Modified,
  Deleted,
  Renamed { from: PathBuf },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileDiff {
  Text {
    /// The actual diff snippet
    details: String,
    /// Total lines in the diff before truncation
    diff_size: usize,
    /// Number of added lines (`+`) across the whole diff
    additions: usize,
    /// Number of deleted lines (`-`) across the whole diff
    deletions: usize,
    /// Whether `details` was capped at `max_lines_per_file`
    truncated: bool,
  },
  Binary,
  Skipped {
    reason: String,
  },
}

fn change_status(delta: &git2::DiffDelta) -> ChangeStatus {
  match delta.status() {
    git2::Delta::Added => ChangeStatus::Added,
    git2::Delta::Deleted => ChangeStatus::Deleted,
    git2::Delta::Renamed => ChangeStatus::Renamed {
      from: delta
        .old_file()
        .path()
        .map_or_else(|| PathBuf::from("unknown"), PathBuf::from),
    },
    _ => ChangeStatus::Modified,
  }
}

fn is_lockfile(path: &Path) -> bool {
  matches!(
    path.to_str(),
    Some(
      "Cargo.lock"
        | "yarn.lock"
        | "package-lock.json"
        | "npm-shrinkwrap.json"
        | "pnpm-lock.yaml"
        | "Gemfile.lock"
        | "poetry.lock"
        | "Pipfile.lock"
        | "composer.lock"
        | "go.sum"
        | "bun.lockb"
        | "bun.lock"
        | "uv.lock"
    )
  )
}

pub fn get_staged_diff(
  max_lines_per_file: usize
) -> Result<BTreeMap<PathBuf, FileChange>, git2::Error> {
  let mut file_diffs = BTreeMap::new();

  let repo = Repository::open_from_env()?;
  let index = repo.index()?;

  let head_tree = match repo.head() {
    Ok(head) => Some(head.peel_to_tree()?),
    Err(err)
      if matches!(
        err.code(),
        git2::ErrorCode::UnbornBranch | git2::ErrorCode::NotFound
      ) =>
    {
      None
    }
    Err(err) => return Err(err),
  };

  let diff = repo.diff_tree_to_index(head_tree.as_ref(), Some(&index), None)?;

  for (i, delta) in diff.deltas().enumerate() {
    let path = delta
      .new_file()
      .path()
      .or_else(|| delta.old_file().path())
      .map_or_else(|| PathBuf::from("unknown"), PathBuf::from);

    let file_diff = if delta.flags().is_binary() {
      FileDiff::Binary
    } else if is_lockfile(&path) {
      FileDiff::Skipped {
        reason: "Lockfile ignored".to_string(),
      }
    } else if let Some(patch) = Patch::from_diff(&diff, i)? {
      text_diff(&patch, max_lines_per_file)?
    } else {
      continue;
    };

    file_diffs.insert(
      path.clone(),
      FileChange {
        path,
        status: change_status(&delta),
        diff: file_diff,
      },
    );
  }

  Ok(file_diffs)
}

fn text_diff(
  patch: &Patch<'_>,
  max_lines: usize,
) -> Result<FileDiff, git2::Error> {
  let (_, additions, deletions) = patch.line_stats()?;
  let delta = patch.delta();
  let name_of = |file: git2::DiffFile<'_>| {
    file
      .path()
      .and_then(Path::to_str)
      .unwrap_or("dev/null")
      .to_owned()
  };

  let mut diff_size = 0_usize;
  let mut captured = 0_usize;
  let mut truncated = false;
  let mut details = format!(
    "--- a/{}\n+++ b/{}\n",
    name_of(delta.old_file()),
    name_of(delta.new_file())
  );

  for h in 0..patch.num_hunks() {
    let (hunk, num_lines) = patch.hunk(h)?;
    diff_size = diff_size.saturating_add(num_lines);
    if truncated {
      continue;
    }

    details.push_str(String::from_utf8_lossy(hunk.header()).trim_end());
    details.push('\n');

    for l in 0..num_lines {
      let line = patch.line_in_hunk(h, l)?;
      let origin = line.origin();
      if !matches!(origin, '+' | '-' | ' ') {
        continue;
      }
      if captured >= max_lines {
        truncated = true;
        break;
      }

      details.push(origin);
      details.push_str(String::from_utf8_lossy(line.content()).trim_end_matches(['\r', '\n']));
      details.push('\n');
      captured = captured.saturating_add(1);
    }
  }

  Ok(FileDiff::Text {
    details: details.trim().to_string(),
    diff_size,
    additions,
    deletions,
    truncated,
  })
}
