import { test, beforeEach } from "node:test";
import assert from "node:assert/strict";
import { fake, log, reset } from "./stub/herdr.mjs";
import { inboxTick, resetInbox, KEY_BUSY, terminalOf, setBusy, busyNow } from "../mods/flockbook/inbox.js";
import { busyTerminals, Composer, reportsHead, REPORTS_MAX_H } from "../mods/flockbook/composer.js";
import { textOf, byId } from "./stub/ui.mjs";
import { noteLine } from "../mods/flockbook/chat.js";
import { fakeCx } from "./fake-cx.mjs";
import { agent, space } from "./fixtures.mjs";
import { forgetCommands } from "../mods/flockbook/sidecar.js";
import { KEY_CONFIG } from "../mods/flockbook/config.js";

const jl = (...lines) => ({ code: 0, stdout: lines.map((l) => JSON.stringify(l)).join("\n") + "\n", stderr: "" });
const header = (cmd) => ({ type: "header", protocol: 1, sidecar: "0.1.0", cmd });
const end = { type: "end", ok: true };
let commands, counts, delivered;
beforeEach(() => {
  reset(); resetInbox(); forgetCommands();
  commands = ["version", "send", "inbox"];
  counts = [];
  delivered = [];
  fake.shared[KEY_CONFIG] = { file: { inbox: "on" }, bad: false, text: "" };
  fake.exec = (_cmd, args) => {
    if (args[0] === "version") return jl(header("version"), { type: "version", commands }, end);
    if (args[0] === "inbox" && args[1] === "list") return jl(header("inbox"), ...counts, end);
    if (args[0] === "inbox" && args[1] === "deliver") {
      const to = args[args.indexOf("--to") + 1];
      delivered.push(to);
      return jl(header("inbox"), { type: "inbox_deliver", result: "delivered", id: "d-1", count: 1 }, end);
    }
    return jl(header(args[0]), end);
  };
});

const inboxCalls = () => log.exec.filter(([, a]) => a[0] === "inbox").map(([, a]) => a.slice(0, 2).join(" "));

test("off: the helper is not asked", async () => {
  fake.shared[KEY_CONFIG] = { file: {}, bad: false, text: "" };
  assert.deepEqual(await inboxTick(10_000), []);
  assert.equal(log.exec.length, 0);
});

test("a helper without the inbox command: nothing is delivered", async () => {
  commands = ["version", "send"];
  await inboxTick(10_000);
  assert.deepEqual(inboxCalls(), []);
});

test("only due reports for a terminal the person is not typing to", async () => {
  counts = [
    { type: "inbox_count", to: "t1", pending: 2, due_at: 9_000 },
    { type: "inbox_count", to: "t2", pending: 1, due_at: 11_000 },
    { type: "inbox_count", to: "t3", pending: 1, due_at: 1_000 },
  ];
  fake.shared[KEY_BUSY] = { a: ["t3"] };
  const done = await inboxTick(10_000);
  assert.deepEqual(delivered, ["t1"], "t2 is not due; the person has a draft for t3");
  assert.equal(done[0].result, "delivered");
  assert.deepEqual(inboxCalls(), ["inbox list", "inbox deliver"]);
});

test("one round at a time", async () => {
  counts = [{ type: "inbox_count", to: "t1", pending: 1, due_at: 0 }];
  const [a, b] = await Promise.all([inboxTick(10_000), inboxTick(10_000)]);
  assert.equal(a.length + b.length, 1);
  assert.deepEqual(delivered, ["t1"]);
});

test("the busy terminals: the box with text or files, a send going out, drafts", () => {
  const c = { address: "hc:t1", empty: true, sending: false, files: [], drafts: new Map() };
  assert.deepEqual(busyTerminals(c), []);
  assert.deepEqual(busyTerminals({ ...c, empty: false }), ["t1"]);
  assert.deepEqual(busyTerminals({ ...c, sending: true }), ["t1"]);
  assert.deepEqual(busyTerminals({ ...c, drafts: new Map([["t2", { text: " hi ", files: [] }], ["t3", { text: "  ", files: [] }]]) }), ["t2"]);
  assert.equal(terminalOf("hc:t9"), "t9");
});

test("a delivered batch's line counts its reports", () => {
  assert.equal(noteLine({ from: "inbox", text: "t2 w · done: PR opened\nt3 · stuck: CI", inbox: { count: 2 } }), "↳ 2 reports: t2 w · done: PR opened …");
  assert.equal(noteLine({ from: "t2 docs-worker", text: "Done." }), "↳ docs-worker: Done.");
});

test("each chat box keeps its own busy terminals; an empty box clears only its own", () => {
  setBusy("a", ["t1"]);
  setBusy("b", []);
  assert.deepEqual([...busyNow()], ["t1"], "a second, empty box does not erase the first box's draft");
  setBusy("b", ["t2"]);
  assert.deepEqual([...busyNow()].sort(), ["t1", "t2"]);
  setBusy("a", []);
  assert.deepEqual(fake.shared[KEY_BUSY], { b: ["t2"] });
});

test("the busy set is read again before each delivery", async () => {
  counts = [
    { type: "inbox_count", to: "t1", pending: 1, due_at: 0 },
    { type: "inbox_count", to: "t2", pending: 1, due_at: 0 },
  ];
  const deliver = fake.exec;
  fake.exec = (cmd, args) => {
    // The person starts a draft for t2 while t1's batch goes out.
    if (args[1] === "deliver") setBusy("a", ["t2"]);
    return deliver(cmd, args);
  };
  await inboxTick(10_000);
  assert.deepEqual(delivered, ["t1"]);
});

test("files in an empty box make its terminal busy; removing them clears it", () => {
  fake.spaces = [space()];
  fake.agents = [agent("t1", "idle")];
  const cx = fakeCx(); const c = new Composer(cx);
  c.box(fake.agents[0]);
  c.addFiles(["/tmp/a.png"], cx);
  assert.deepEqual([...busyNow()], ["t1"]);
  const el = c.render(fake.agents[0], new Proxy({}, { get: (_t, k) => `#${k}` }));
  byId(el, "file-x-0")._h.on_click({}, cx);
  assert.deepEqual([...busyNow()], []);
});

const item = (summary, pending, from = "t2 docs-worker", status = "done") => ({ type: "inbox_item", id: summary, from, status, summary, ts: 0, pending, delivery: pending ? null : "d-1" });

test("the reports bar's line: those waiting and the first of them, else how many went in", () => {
  assert.equal(reportsHead([item("PR #12 opened\nmore", true), item("b", true, "t3", "stuck"), item("c", false)]), "2 reports wait · t2 docs-worker · done: PR #12 opened");
  assert.equal(reportsHead([item("c", false)]), "1 report in");
});

test("the reports bar: read with the status, shown over the box, a click shows each report", async () => {
  fake.spaces = [space()];
  fake.agents = [agent("t1", "idle")];
  counts = [item("PR #12 opened", true), item("old", false)];
  const cx = fakeCx(); const c = new Composer(cx);
  c.box(fake.agents[0]);
  await c.pollStatus(cx);
  assert.ok(log.exec.some(([, a]) => a.slice(0, 4).join(" ") === "inbox list --to t1"));
  const theme = new Proxy({}, { get: (_t, k) => `#${k}` });
  let el = c.render(fake.agents[0], theme);
  assert.match(textOf(byId(el, "reports")), /1 report wait · t2 docs-worker · done: PR #12 opened/);
  assert.equal(byId(el, "report-0"), null);
  byId(el, "reports")._h.on_click({}, cx);
  el = c.render(fake.agents[0], theme);
  assert.match(textOf(byId(el, "report-1")), /old/);
  const list = byId(el, "reports-list");
  assert.equal(list._a.max_h, REPORTS_MAX_H, "a long list scrolls inside the bar");
});

test("the reports bar is not drawn with the inbox off", async () => {
  fake.shared[KEY_CONFIG] = { file: {}, bad: false, text: "" };
  fake.spaces = [space()];
  fake.agents = [agent("t1", "idle")];
  counts = [item("x", true)];
  const cx = fakeCx(); const c = new Composer(cx);
  c.box(fake.agents[0]);
  await c.pollStatus(cx);
  assert.ok(!log.exec.some(([, a]) => a[0] === "inbox"));
  assert.equal(byId(c.render(fake.agents[0], new Proxy({}, { get: (_t, k) => `#${k}` })), "reports"), null);
});
