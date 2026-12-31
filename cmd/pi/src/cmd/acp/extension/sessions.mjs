// Loaded by `pi --mode acp` with `-e` into a pi of its own, which exits once the command is done.
// The binary has no SDK on disk, but gives it to the extensions it loads. Uses pi's own session
// code so folders, settings and file migrations match pi's. The command is a JSON array in
// PB_ACP_SESSIONS; prints one JSON value on stdout.
//
//   list [cwd]       sessions of `cwd`, or of every folder, newest first
//   find <cwd> <id>  the session file of `id` in `cwd`, or null
//   delete <id>      deletes the session's file and its subagents' (`<id>.sub<n>`); null when
//                    there is none
//   title <id> <t>   stores a title for a session pi is not running; null when there is none

import { unlinkSync, writeSync } from "node:fs";
import { homedir } from "node:os";
import { resolve } from "node:path";
import { setTimeout } from "node:timers/promises";
import { SessionManager, SettingsManager, getAgentDir } from "@earendil-works/pi-coding-agent";

const [command, ...args] = JSON.parse(process.env.PB_ACP_SESSIONS);

// Pi's own order: `--session-dir` (never passed by `pi --mode acp`), the environment, then settings.
const env = process.env.PI_CODING_AGENT_SESSION_DIR;
const dir = env
  ? resolve(env.replace(/^~(?=$|[\\/])/, homedir()))
  : SettingsManager.create(process.cwd(), getAgentDir()).getSessionDir();

const byId = async (id) => (await SessionManager.listAll(dir)).filter((s) => s.id === id);

// Not process.stdout, which pi redirects to stderr. The pipe is non-blocking, so a long list
// fails with EAGAIN until the reader catches up.
const print = async (text) => {
  let rest = Buffer.from(text);
  while (rest.length > 0) {
    try {
      rest = rest.subarray(writeSync(1, rest));
    } catch (e) {
      if (e.code !== "EAGAIN") throw e;
      await setTimeout(5);
    }
  }
};

export default async function () {
  let out = null;
  switch (command) {
    case "list": {
      const sessions = args[0] ? await SessionManager.list(args[0], dir) : await SessionManager.listAll(dir);
      sessions.sort((a, b) => b.modified - a.modified);
      out = sessions.map(({ id, cwd, name, firstMessage, modified }) => ({ id, cwd, name, firstMessage, modified }));
      break;
    }
    case "find":
      out = SessionManager.findById(args[0], args[1], dir) ?? null;
      break;
    case "delete": {
      const prefix = `${args[0]}.sub`;
      const child = (id) => id.startsWith(prefix) && /^\d+$/.test(id.slice(prefix.length));
      for (const session of await SessionManager.listAll(dir)) {
        if (session.id === args[0] || child(session.id)) {
          unlinkSync(session.path);
          out = args[0];
        }
      }
      break;
    }
    case "title":
      for (const session of await byId(args[0])) {
        SessionManager.open(session.path, dir).appendSessionInfo(args[1]);
        out = args[1];
      }
      break;
    default:
      throw new Error(`unknown command ${command}`);
  }
  await print(JSON.stringify(out) + "\n");
  process.exit(0);
}
