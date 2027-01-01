---
name: pi-subagent-review-loop
description: Implement a plan or set of features by delegating the coding to the pi agent (`mcp__pi__run`), then reviewing and sending back fixes until done. Use when asked to delegate, or run an execute/review loop.
---

# Subagent review loop

You are the orchestrator and reviewer. Pi does the heavy work: it explores, writes all the code including fixes, and reviews it first. You guide it, decide, and do the final review. Keep your own context small, as every call you make pays for all of it again.

## Inputs

- **Plan:** use the plan, file or features the user names. Otherwise use the plan agreed in this conversation. If there is neither, ask what to implement.
- **Subagent defaults**, unless the user says otherwise:
  - Tool: `mcp__pi__run`
  - `model`: `prospecta/sail/deepseek-flash-flex`. Always pass it; the server's own default is a different model.
  - `thinking`: `medium` for a task's first run and for hard fixes, `low` for small fixes. A level the user names applies to every run.

If the pi tools are deferred, load them with ToolSearch: `select:mcp__pi__run,mcp__pi__compact,mcp__pi__list_models,mcp__pi__list_sessions`. Check the model against `mcp__pi__list_models` once before the first task.

If the model isn't listed, show the user the models that are and ask which to use. Don't pick one yourself.

If the tool is unavailable, stop and say so. Don't write the code yourself.

## Before starting

Split the plan into independently reviewable tasks. Size each so that pi's first run ends below about 200k tokens of context: split one that covers several behaviors or needs much reading of libraries, and group small related changes.

For each task, note what it depends on, which files it will probably change, and what could run beside it (see **Parallel work**).

Keep the plan's state on disk (see **Notes**), so that a new orchestrator session can take over between tasks. If the plan already has notes, continue from them.

If the checkout has uncommitted work that isn't part of the plan, or another session is working in it, use a new git worktree for the whole loop.

Note the current git state, including any uncommitted changes, so you can isolate each task's diff.

## Sessions

- Use one writing session per task. Omit `session_id` to start it, then keep the ID it returns and pass it on every follow-up for that task.
- `model`, `cwd` and `read_only` are fixed when the session is created. To change one, start a new session. `thinking` can change on any call.
- Set `cwd` to the absolute path of the repository or worktree. Set `read_only` for reviewers only. It leaves pi without a shell, so it can't write files or run `git diff` or tests.
- `run` returns the size of the session's context. Above 200k, call `mcp__pi__compact` before you continue the session, and name in `instructions` what it must keep: the requirements, decisions, changed files and open findings. Stay below 350k. `compact` can't reduce a run in progress; only the size of the task can. If it fails, start a new session with the brief, the current state and the findings.
- If you lose a session ID, find it with `mcp__pi__list_sessions`, which shows the 20 most recent.
- A run can take hours. When you start the first one, tell the user that `pi --mode mcp --list` shows the sessions and `pi --mode mcp --tail <session_id>` follows one live.
- Sessions share the filesystem. Don't edit the working tree while a writing session is running.

### Interrupted runs

A run that is cancelled or disconnected can leave half-finished edits. Before doing anything else:

1. Find its session with `mcp__pi__list_sessions`, or with `pi --mode mcp --list`, which also shows whether it is still running. Wait for one that is; don't start a second run on the same files.
2. Read the diff to see what was done.
3. Continue the same session: say that it was interrupted, what is done and what is left. Start a new session only if it can't be resumed.

If the user stopped the run, wait for their instructions instead.

## Notes

For a plan with more than two tasks, keep this folder. For a smaller one, a single `index.md` will do.

```text
~/.cache/pi/notes/<repo>-<plan>/
  index.md             goal, tasks (state, session ID, commit), decisions, and when to read each note
  tasks/<task>.md      the brief of a task
  notes/<subject>.md   facts about one subject that later tasks need
```

- Use the absolute path in briefs: worktrees don't share files that git ignores. Name the notes a task needs, usually two or three, so that pi reads nothing else.
- Notes hold verified facts that the code doesn't show, with their source, and names of functions rather than line numbers. No progress reports, secrets or personal data.
- Replace facts that are no longer true instead of adding to them. Split a note at about 150 lines. Define a term in the note of its subject.
- Each file has one writer: you for `index.md` and briefs, and for a note the session whose brief names it.
- Once the plan is finished, move facts worth keeping to the repository's docs, then delete the plan's folder and no other. Finished means merged, or that the user says so; an open PR isn't. Notes without changes for 30 days are deleted automatically.

## Loop

1. **Scout**, when the task touches code or libraries you can't point to. Ask a new session to write a note: files and functions to change, signatures of the library calls needed, existing helpers, and edge cases. It may write only that note, and answers with its path and a summary of a few lines. Afterwards, check with `git status` that it changed nothing else. Skip the scout when you already know the files.
2. **Brief.** Write the brief to its file, and let the `prompt` of a new session point to it. Pi can't see this conversation. Keep it short and exact: the goal and why it matters, limits, what is out of scope, acceptance criteria with the known edge cases, the notes to read and to update, and the commands to run. Don't explore to write it. Always include these rules:
   - Don't commit, push or open a PR, unless the plan says that pi should.
   - Search first, then read only the ranges you need. Limit output to about 200 lines. Don't reread unchanged files, or `AGENTS.md`, which is already loaded.
   - While working, run only the affected tests. Run the full checks once at the end.
   - Run builds and tests with a time limit: generous for builds, 20 minutes or more, and a little over the expected time for a script, which should print its progress. A timeout is a failure to investigate, not a reason to skip the check.
   - After two failed attempts at an approach, stop and report what you learned. Don't redesign.
   - End by writing the complete diff, with new files, to `<task>.diff` in the plan's folder. Report its path, the files changed and why, the checks run with their actual results, and deviations, assumptions and anything unfinished.
3. **Approach**, for a hard design problem only: first ask for an approach in about 10 lines, without edits. Approve or correct it, then continue the session.
4. **Execute.** Call `mcp__pi__run`.
5. **First review by pi.** Give a new `read_only` session the requirements and the path of the diff, and ask for bugs, missed requirements and weak tests, with file and line. Meanwhile, rerun the checks yourself. Send the findings you agree with to the writing session. Skip this for a small change.
6. **Your review.** Read the actual diff; passing tests and pi's reports don't replace it, as tests can assert the wrong behavior. Look for correctness, missed requirements, edge cases, weak tests, unnecessary changes, and fit with the existing code. In later rounds, read only what changed. Print only failures and totals of checks, and run slow ones in the background.
7. **Feedback.** For each finding, give the file and line, the problem, and what a good result looks like, and mark it as **blocking** or **nit**. Never offer a choice of designs: pick one, or ask for an approach. Send small findings in one batch. Send a hard one in a run of its own, after the small ones. If pi changed anything after you ran the checks, rerun them.
8. **Repeat** from step 4 until the task is done.

## Parallel work

Look for it, but never at the cost of quality. When in doubt, run in sequence.

Scouts and reviewers can always run in parallel: scout the next task while the current one is being written, or several areas of one task at once. A scout beside a writing session sees half-finished edits, so point it at other files, and let it name functions rather than line numbers.

Run two writing sessions at once only if all of these hold:

- neither needs the other's result, or an interface that is still undecided
- they change different files, including module lists, registries and lock files
- each can be tested and reviewed by itself
- neither has an open design question

Use at most 2, each in its own git worktree through `cwd`. Files that git ignores aren't in a new worktree, so copy what the brief needs. Review each task by itself, combine them one at a time, and rerun the full checks after each. Pi resolves conflicts; after one, run the remaining tasks in sequence. Never run timing-sensitive tests beside other heavy work.

## Done means

- all acceptance criteria are met
- all checks pass when you run them on the final code
- no blocking findings remain, and each nit is fixed or deliberately dropped with a reason

After 4 review rounds on one task, or if the same issue survives two attempts, stop and tell the user what is stuck and what you recommend. Don't lower the bar to finish.

## At the end

Check the combined result once for problems between tasks. Then report what was built, the final check results, any dropped nits, and any decisions the user should look at.
