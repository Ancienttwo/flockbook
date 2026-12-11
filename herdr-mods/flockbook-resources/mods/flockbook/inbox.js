// The inbox (docs/protocol.md, Inbox): reports worker agents left for another agent go into that agent's box as one
// block when it is free. The helper keeps them and checks again before it types; this file only says when to ask.
// Off unless the setting `inbox` is on, and only with a helper that has the `inbox` command.
import { shared, setShared } from "herdr";
import * as sidecar from "./sidecar.js";
import { setting } from "./config.js";

// How often the bar asks. The 3 s wait is the helper's (due_at); a round each second delivers within 1 s of it.
export const INBOX_MS = 1000;
// Each chat box's busy terminals (composer.js), by the box's key: { key: ["t1"] }. A box with none has no entry, so one
// box never clears what another box holds.
export const KEY_BUSY = "flockbook.inbox.busy";
export function setBusy(key, terminals) {
  const all = shared(KEY_BUSY) ?? {};
  if ((all[key] ?? []).join(",") === terminals.join(",")) return;
  const next = { ...all };
  if (terminals.length) next[key] = terminals; else delete next[key];
  setShared(KEY_BUSY, next);
}
// The terminals any chat box is busy with, now.
export const busyNow = () => new Set(Object.values(shared(KEY_BUSY) ?? {}).flat());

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
    const done = [];
    for (const c of r.lines.filter((l) => l.type === "inbox_count")) {
      // Read again for each terminal: the person may start typing while an earlier one is delivered.
      if (!c.pending || c.due_at > now || busyNow().has(c.to)) continue;
      const d = await sidecar.inboxDeliver(c.to);
      const line = d.lines.find((l) => l.type === "inbox_deliver");
      if (line) done.push({ to: c.to, ...line });
    }
    return done;
  } finally { running = false; }
}
// For tests.
export const resetInbox = () => { running = false; };
