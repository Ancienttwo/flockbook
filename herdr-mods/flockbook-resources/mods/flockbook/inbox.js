// The inbox (docs/protocol.md, Inbox): reports worker agents left for another agent go into that agent's box as one
// block when it is free. The helper keeps them and checks again before it types; this file only says when to ask.
// Off unless the setting `inbox` is on, and only with a helper that has the `inbox` command.
import { shared } from "herdr";
import * as sidecar from "./sidecar.js";
import { setting } from "./config.js";

// How often the bar asks. The 3 s wait is the helper's (due_at); a round each second delivers within 1 s of it.
export const INBOX_MS = 1000;
// The terminals whose box in the chat has text or files, or whose message is going out (composer.js).
export const KEY_BUSY = "flockbook.inbox.busy";

// "hc:t1" → "t1": the helper's inbox names terminals by their address.
export const terminalOf = (address) => String(address ?? "").replace(/^hc:/, "");

let running = false;

// One round: the terminals with due reports, then `inbox deliver` for each one the person is not typing to. One
// round at a time over every copy of this mod; a round that finds nothing due asks the helper once.
export async function inboxTick(now = Date.now()) {
  if (running || setting("inbox") !== "on") return [];
  running = true;
  try {
    if (!(await sidecar.hasCommand("inbox"))) return [];
    const r = await sidecar.inboxCounts();
    if (r.error) return [];
    const busy = new Set(shared(KEY_BUSY) ?? []);
    const done = [];
    for (const c of r.lines.filter((l) => l.type === "inbox_count")) {
      if (!c.pending || c.due_at > now || busy.has(c.to)) continue;
      const d = await sidecar.inboxDeliver(c.to);
      const line = d.lines.find((l) => l.type === "inbox_deliver");
      if (line) done.push({ to: c.to, ...line });
    }
    return done;
  } finally { running = false; }
}
// For tests.
export const resetInbox = () => { running = false; };
