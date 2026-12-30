# git-ai

Writes commit messages and pull requests with a model behind an OpenAI-compatible API. With `git-ai` on your `PATH`, git runs it as `git ai`.

```bash
export OPENAI_BASE_URL="https://api.openai.com/v1"
export OPENAI_API_KEY="..."
export GIT_AI_MODEL_ID="gpt-4o"

# Commit the staged changes with a generated Conventional Commit message
git add .
git ai commit

# Push the branch, and open its pull request or update the open one
git ai pr
```

`--dry` prints the result without committing or pushing. `git ai commit -n` skips the commit hooks. `git ai pr` takes `--base <branch>` (default: the repository's default branch) and `--draft`.

The staged diff, or the branch's diff, is sent to the API. Lockfiles in the repository's root are left out of commit diffs, and each file is cut to 400 lines (`--max-lines-per-file`).

| Option | Variables | |
| --- | --- | --- |
| `--openai-api-url` | `GIT_AI_OPENAI_API_URL`, `OPENAI_BASE_URL`, `OPENAI_API_BASE` | API endpoint, required |
| `--openai-api-token` | `GIT_AI_OPENAI_API_KEY`, `OPENAI_API_KEY` | API token |
| `--model` | `GIT_AI_MODEL_ID` | Model ID, required |
| `--gitea-token` | `GITEA_TOKEN` | Used for remotes that aren't on GitHub |

The first variable that is set wins. Pull requests on GitHub go through the [`gh`](https://cli.github.com) CLI, which must be signed in. Every other remote is treated as Gitea.
