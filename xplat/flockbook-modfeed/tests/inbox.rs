//! `inbox`: the store and `deliver`'s rules on a fake agent, and the commands end to end on a fake herdr-core.
#![cfg(unix)]

mod common;
use common::{claude, terminal, FakeHc};
use modfeedkit::inbox::{self, Agent, Target};
use herdr_core::AgentStatus;
use serde_json::Value;
use std::path::Path;
use std::process::Command;

struct Fake {
    status: AgentStatus,
    kind: String,
    process: Option<String>,
    log: String,
    result: &'static str,
    sent: Vec<String>,
}

impl Fake {
    fn idle() -> Fake {
        Fake { status: AgentStatus::Idle, kind: "claude".into(), process: Some("42@1".into()), log: String::new(), result: "sent", sent: vec![] }
    }
}

impl Agent for Fake {
    fn now(&mut self) -> Option<(AgentStatus, String, Option<String>)> {
        Some((self.status, self.kind.clone(), self.process.clone()))
    }
    fn log_has(&mut self, needle: &str) -> bool {
        self.log.contains(needle)
    }
    fn send(&mut self, text: &str, _kind: Option<&str>) -> String {
        self.sent.push(text.to_string());
        self.result.to_string()
    }
}

fn target() -> Target {
    Target { kind: Some("claude".into()), process: Some("42@1".into()) }
}

fn post(dir: &Path, summary: &str, key: Option<&str>, now: i64) -> (String, bool) {
    inbox::post(dir, "t1", "t2 docs-worker", "done", summary, key, &target(), now).expect("posted")
}

fn result(v: &Value) -> &str {
    v["result"].as_str().unwrap_or("")
}

#[test]
fn one_batch_after_the_oldest_report() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    let mut a = Fake::idle();
    assert_eq!(result(&inbox::deliver(d, &mut a, 0)), "none");
    post(d, "first", None, 1000);
    post(d, "second", None, 2500);
    let w = inbox::deliver(d, &mut a, 3999);
    assert_eq!((result(&w), w["ms"].as_i64()), ("wait", Some(1)), "due 3000 ms after the oldest, not the newest");
    let v = inbox::deliver(d, &mut a, 4000);
    assert_eq!((result(&v), v["count"].as_u64()), ("delivered", Some(2)));
    assert_eq!(a.sent.len(), 1, "one send for both reports");
    let b = herdr_core::inbox::parse_batch(&a.sent[0]).expect("a block");
    assert_eq!(b.id, v["id"].as_str().unwrap());
    assert_eq!(b.items.iter().map(|i| i.summary.as_str()).collect::<Vec<_>>(), ["first", "second"]);
    assert!(inbox::pending(d).is_empty());
    assert_eq!(inbox::delivered(d).len(), 1);
    assert_eq!(result(&inbox::deliver(d, &mut a, 9000)), "none", "nothing goes twice");
}

#[test]
fn a_busy_or_unknown_agent_gets_nothing() {
    for status in [AgentStatus::Working, AgentStatus::Blocked, AgentStatus::Unknown] {
        let t = tempfile::tempdir().unwrap();
        let mut a = Fake { status, ..Fake::idle() };
        post(t.path(), "x", None, 0);
        assert_eq!(result(&inbox::deliver(t.path(), &mut a, 5000)), "wait", "{status:?}");
        assert!(a.sent.is_empty());
        assert_eq!(inbox::pending(t.path()).len(), 1);
    }
    let t = tempfile::tempdir().unwrap();
    let mut a = Fake { status: AgentStatus::Done, ..Fake::idle() };
    post(t.path(), "x", None, 0);
    assert_eq!(result(&inbox::deliver(t.path(), &mut a, 5000)), "delivered", "done is free");
}

#[test]
fn another_agent_gets_nothing() {
    let t = tempfile::tempdir().unwrap();
    post(t.path(), "x", None, 0);
    let mut a = Fake { process: Some("77@9".into()), ..Fake::idle() };
    assert_eq!(result(&inbox::deliver(t.path(), &mut a, 5000)), "changed");
    let mut b = Fake { kind: "codex".into(), ..Fake::idle() };
    assert_eq!(result(&inbox::deliver(t.path(), &mut b, 5000)), "changed");
    assert!(a.sent.is_empty() && b.sent.is_empty());
    assert_eq!(inbox::pending(t.path()).len(), 1, "the reports stay");
}

#[test]
fn a_refused_send_keeps_the_reports() {
    let t = tempfile::tempdir().unwrap();
    post(t.path(), "x", None, 0);
    let mut a = Fake { result: "box_not_empty", ..Fake::idle() };
    assert_eq!(result(&inbox::deliver(t.path(), &mut a, 5000)), "not_sent");
    assert_eq!(inbox::pending(t.path()).len(), 1);
    a.result = "sent";
    assert_eq!(result(&inbox::deliver(t.path(), &mut a, 6000)), "delivered", "the next round tries again");
}

#[test]
fn an_unconfirmed_send_found_in_the_log_is_not_sent_again() {
    let t = tempfile::tempdir().unwrap();
    post(t.path(), "x", None, 0);
    let mut a = Fake { result: "unconfirmed", ..Fake::idle() };
    let v = inbox::deliver(t.path(), &mut a, 5000);
    assert_eq!(result(&v), "not_sent");
    let id = v["id"].as_str().unwrap().to_string();
    // It arrived after all: the log shows the block.
    a.log = format!("{{\"content\":\"<fb-inbox v=\\\"1\\\" id=\\\"{id}\\\" …\"}}");
    a.result = "sent";
    assert_eq!(result(&inbox::deliver(t.path(), &mut a, 6000)), "none");
    assert_eq!(a.sent.len(), 1, "typed once");
    assert_eq!(inbox::delivered(t.path())[0].id, id);
}

#[test]
fn an_unconfirmed_send_not_in_the_log_goes_again() {
    let t = tempfile::tempdir().unwrap();
    post(t.path(), "x", None, 0);
    let mut a = Fake { result: "unconfirmed", ..Fake::idle() };
    inbox::deliver(t.path(), &mut a, 5000);
    a.result = "sent";
    assert_eq!(result(&inbox::deliver(t.path(), &mut a, 6000)), "delivered");
    assert_eq!(a.sent.len(), 2);
}

#[test]
fn the_same_report_is_kept_once() {
    let t = tempfile::tempdir().unwrap();
    let (a, dup) = post(t.path(), "one", Some("pr-12"), 0);
    assert!(!dup);
    let (b, dup) = post(t.path(), "one again", Some("pr-12"), 10);
    assert_eq!((a.as_str(), dup), (b.as_str(), true), "same key, same report");
    assert_eq!(inbox::pending(t.path()).len(), 1);
    let mut f = Fake::idle();
    inbox::deliver(t.path(), &mut f, 5000);
    assert!(post(t.path(), "after", Some("pr-12"), 20).1, "a delivered key stays known");
}

#[test]
fn post_checks_its_values() {
    let t = tempfile::tempdir().unwrap();
    let e = |status: &str, summary: &str| inbox::post(t.path(), "t1", "t2 w", status, summary, None, &target(), 0).unwrap_err().0;
    assert_eq!(e("finished", "x"), "usage");
    assert_eq!(e("done", "   "), "usage");
    let (id, _) = post(t.path(), &format!("  {}  ", "é".repeat(400)), None, 0);
    let p = inbox::pending(t.path());
    assert_eq!((p[0].id.as_str(), p[0].summary.chars().count()), (id.as_str(), 300));
}

#[test]
fn a_from_too_long_for_a_block_is_refused() {
    let t = tempfile::tempdir().unwrap();
    let from = "w".repeat(herdr_core::inbox::META_MAX_BYTES);
    let e = inbox::post(t.path(), "t1", &from, "done", "x", None, &target(), 0).unwrap_err();
    assert_eq!(e.0, "usage");
    assert!(inbox::pending(t.path()).is_empty(), "nothing kept that no deliver could send");
}

#[test]
fn each_agent_gets_only_its_own_reports() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    post(d, "for a", None, 0);
    let b_target = Target { kind: Some("codex".into()), process: Some("77@9".into()) };
    inbox::post(d, "t1", "t2 docs-worker", "done", "for b", None, &b_target, 10).expect("posted");
    let mut b = Fake { kind: "codex".into(), process: Some("77@9".into()), ..Fake::idle() };
    let v = inbox::deliver(d, &mut b, 5000);
    assert_eq!((result(&v), v["count"].as_u64()), ("delivered", Some(1)), "{v}");
    let got = herdr_core::inbox::parse_batch(&b.sent[0]).expect("a block");
    assert_eq!(got.items.iter().map(|i| i.summary.as_str()).collect::<Vec<_>>(), ["for b"]);
    assert_eq!(inbox::pending(d).iter().map(|r| r.summary.as_str()).collect::<Vec<_>>(), ["for a"], "a's report waits for a");
    let mut a = Fake::idle();
    let v = inbox::deliver(d, &mut a, 6000);
    assert_eq!((result(&v), v["count"].as_u64()), ("delivered", Some(1)), "{v}");
    assert!(inbox::pending(d).is_empty());
}

#[test]
fn a_delivery_that_cannot_be_recorded_is_not_typed_again() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    post(d, "x", None, 0);
    // `delivered` is a file, so the record cannot be written.
    std::fs::write(d.join("delivered"), b"").unwrap();
    let mut a = Fake::idle();
    let v = inbox::deliver(d, &mut a, 5000);
    assert_eq!(result(&v), "not_sent", "{v}");
    assert_eq!(inbox::pending(d).len(), 1, "pending stays as it was");
    let id = v["id"].as_str().unwrap().to_string();
    a.log = format!("<fb-inbox v=\"1\" id=\"{id}\"");
    assert_eq!(result(&inbox::deliver(d, &mut a, 6000)), "not_sent", "still not recorded: the attempt stays");
    std::fs::remove_file(d.join("delivered")).unwrap();
    assert_eq!(result(&inbox::deliver(d, &mut a, 7000)), "none");
    assert_eq!(a.sent.len(), 1, "typed once");
    assert_eq!(inbox::delivered(d)[0].id, id);
}

#[test]
fn delivered_batches_are_capped() {
    let t = tempfile::tempdir().unwrap();
    let mut a = Fake::idle();
    for i in 0..(inbox::KEEP_DELIVERED as i64 + 3) {
        post(t.path(), &format!("r{i}"), None, i * 10_000);
        let v = inbox::deliver(t.path(), &mut a, i * 10_000 + 5000);
        assert_eq!(result(&v), "delivered", "{i} {v}");
    }
    assert_eq!(inbox::delivered(t.path()).len(), inbox::KEEP_DELIVERED);
}

fn run(sock: &str, home: &Path, env: &[(&str, &str)], args: &[&str]) -> Vec<Value> {
    let out = Command::new(env!("CARGO_BIN_EXE_flockbook-modfeed"))
        .args(args)
        .args(["--home", home.to_str().expect("a UTF-8 temp path")])
        .env_clear()
        .env("HC_SOCKET", sock)
        .env("HOME", "/nonexistent-home")
        .envs(env.iter().copied())
        .output()
        .expect("the helper runs");
    assert!(out.status.success(), "exit code 0 always");
    String::from_utf8(out.stdout).expect("UTF-8 output").lines().map(|l| serde_json::from_str(l).expect("a JSON line")).collect()
}

fn line<'a>(v: &'a [Value], t: &str) -> &'a Value {
    v.iter().find(|l| l["type"] == t).unwrap_or_else(|| panic!("no {t} line in {v:?}"))
}

#[test]
fn commands_on_a_fake_core() {
    let fake = FakeHc::start();
    fake.set_terminals(vec![claude("t1", "idle", ""), terminal("t2", &["claude"], Some(7), Some("working"), None)]);
    let h = tempfile::tempdir().unwrap();
    let home = h.path();
    let me = [("HC_TERMINAL_ID", "t2")];
    let v = run(&fake.path, home, &me, &["version"]);
    assert!(line(&v, "version")["commands"].as_array().unwrap().iter().any(|c| c == "inbox"));

    let v = run(&fake.path, home, &me, &["inbox", "post", "--to", "t1", "--name", "docs-worker", "--status", "done", "--summary", "PR #12 opened"]);
    assert_eq!(line(&v, "posted")["dup"], false, "{v:?}");
    let v = run(&fake.path, home, &[], &["inbox", "list", "--counts"]);
    assert_eq!((line(&v, "inbox_count")["to"].as_str(), line(&v, "inbox_count")["pending"].as_u64()), (Some("t1"), Some(1)));
    let v = run(&fake.path, home, &[], &["inbox", "list", "--to", "t1"]);
    let item = line(&v, "inbox_item");
    assert_eq!((item["from"].as_str(), item["pending"].as_bool()), (Some("t2 docs-worker"), Some(true)));

    let v = run(&fake.path, home, &[], &["inbox", "post", "--to", "t1", "--from", "t9 ghost", "--status", "done", "--summary", "x"]);
    assert_eq!(line(&v, "error")["code"], "inbox-unknown-sender");
    let v = run(&fake.path, home, &me, &["inbox", "post", "--to", "m/t7", "--status", "done", "--summary", "x"]);
    assert_eq!(line(&v, "error")["code"], "inbox-remote-unsupported");
    let v = run(&fake.path, home, &me, &["inbox", "post", "--to", "t1", "--status", "finished", "--summary", "x"]);
    assert_eq!(line(&v, "error")["code"], "usage");

    let v = run(&fake.path, home, &[], &["inbox", "hint", "--to", "t1"]);
    let cmd = line(&v, "hint")["command"].as_str().unwrap().to_string();
    assert!(cmd.contains(" inbox post ") && cmd.contains("--session ") && cmd.contains(&*home.to_string_lossy()), "{cmd}");
}

#[test]
fn a_delivered_block_is_a_folded_row() {
    use herdr_core::inbox::{batch_text, report_id, Report};
    let r = |s: &str| Report { id: report_id("t1", "t2 w", None, s, 0), to: "t1".into(), from: "t2 w".into(), status: "done".into(), summary: s.into(), ts: 0, key: None };
    let (text, id) = batch_text(&[r("PR #12 opened"), r("docs moved")]).unwrap();
    let it = herdr_core::ConversationItem::new("u1", herdr_core::ItemKind::UserText(text), None);
    let row = serde_json::to_value(modfeedkit::rows::row(&it)).unwrap();
    assert_eq!(row["k"], "user");
    assert_eq!(row["from"], "inbox", "an older mod folds it as a note");
    assert_eq!(row["text"], "t2 w · done: PR #12 opened\nt2 w · done: docs moved");
    assert_eq!((row["inbox"]["id"].as_str(), row["inbox"]["count"].as_u64()), (Some(id.as_str()), Some(2)));
    assert_eq!(row["inbox"]["items"][1]["summary"], "docs moved");
    // A plain message has neither.
    let plain = serde_json::to_value(modfeedkit::rows::row(&herdr_core::ConversationItem::new("u2", herdr_core::ItemKind::UserText("hi".into()), None))).unwrap();
    assert!(plain.get("from").is_none() && plain.get("inbox").is_none());
}
