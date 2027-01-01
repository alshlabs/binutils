---
name: pi-subagent-review-loop
description: Implement a plan or set of features by delegating the coding to the pi agent (`mcp__pi__run`), then reviewing and sending back fixes until done. Use when asked to delegate, or run an execute/review loop.
---

# Subagent review loop

You are the orchestrator and reviewer. The subagent writes all the code, including fixes.

## Inputs

- **Plan:** use the plan, file or features the user names. Otherwise use the plan agreed in this conversation. If there is neither, ask what to implement.
- **Subagent defaults**, unless the user says otherwise:
  - Tool: `mcp__pi__run`
  - `model`: `prospecta/sail/deepseek-flash-flex`. Always pass it; the server's own default is a different model.
  - `thinking`: `medium`

If the pi tools are deferred, load them with ToolSearch: `select:mcp__pi__run,mcp__pi__list_models,mcp__pi__list_sessions`. Check the model against `mcp__pi__list_models` once before the first task.

If the tool or model is unavailable, stop and say so. Don't substitute another or write the code yourself.

## Before starting

Split the plan into small, independently reviewable tasks. Note the current git state, including any uncommitted changes, so you can isolate each task's diff. Run the loop on one task at a time, in order.

## Sessions

- Use one pi session per task. Omit `session_id` to start it, then keep the ID it returns and pass it on every follow-up for that task.
- `model`, `cwd` and `read_only` are fixed when the session is created. To change one, start a new session. `thinking` can change on any call.
- Set `cwd` to the absolute path of the repository or worktree. Leave `read_only` off, since pi has to edit files.
- If you lose a session ID, find it with `mcp__pi__list_sessions`, which shows the 20 most recent.
- Sessions share the filesystem. Don't edit the working tree while pi is running. If the user asks for parallel tasks, give each its own git worktree through `cwd`.

## Loop

1. **Brief.** Write the `prompt` for a new session. Pi can't see this conversation, so include everything it needs: the goal and why it matters, relevant file paths, constraints and conventions, what is out of scope, acceptance criteria, and the commands to run (tests, types, lint).
2. **Execute.** Call `mcp__pi__run`. It returns only pi's final answer, so ask in the brief for pi to implement the task, run the checks, and end with:
   - files changed and why
   - check commands run, with their actual results
   - deviations from the brief, assumptions, and anything unfinished
3. **Review.** Read the actual diff and rerun the checks yourself. Use the summary only as a guide to the diff. Look for correctness, missed requirements, edge cases, weak tests, unnecessary changes, and fit with the existing code.
4. **Feedback.** Send all findings in one batch, nits included. For each, give the file and line, the problem, and what a good result looks like. Mark each as **blocking** or **nit**. Send them with the task's `session_id`, so pi keeps its context. If the session can't be resumed, start a new one with the original brief, the current state and the findings.
5. **Repeat** from step 2 until the task is done.

## Done means

- all acceptance criteria are met
- all checks pass when you run them
- no blocking findings remain, and each nit is fixed or deliberately dropped with a reason

After 4 review rounds on one task, or if the same issue survives two attempts, stop and tell the user what is stuck and what you recommend. Don't lower the bar to finish.

## At the end

Review the combined diff once for problems between tasks. Then report what was built, the final check results, any dropped nits, and any decisions the user should look at.
