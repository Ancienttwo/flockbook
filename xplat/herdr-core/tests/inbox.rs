//! The inbox rules against byok-sdk's shared vectors (`fixtures/inbox/frame.vectors.json`, see SOURCE.md there), and a
//! delivered block in a session log.
use herdr_core::conversation::user_visible;
use herdr_core::inbox::{self, Report};
use herdr_core::ItemKind;
use serde_json::{json, Value};

fn vectors() -> Value {
    let p = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/inbox/frame.vectors.json");
    serde_json::from_str(&std::fs::read_to_string(p).expect("vectors file")).expect("vectors JSON")
}

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_else(|| panic!("{k} is a string")).to_string()
}

#[test]
fn frames_as_byok() {
    let v = vectors();
    for c in v["frame"].as_array().expect("frame cases") {
        assert_eq!(inbox::frame(&s(c, "label"), &c["meta"], &s(c, "body")).ok(), Some(s(c, "expect")), "{}", s(c, "name"));
    }
    assert_eq!(v["metaMaxBytes"], json!(inbox::META_MAX_BYTES));
    for c in v["frameRefused"].as_array().expect("refused cases") {
        assert_eq!(inbox::frame(&s(c, "label"), &c["meta"], &s(c, "body")), Err(inbox::MetaTooLong), "{}", s(c, "name"));
    }
    assert_eq!(v["join"], json!("\n"));
}

#[test]
fn summaries_as_byok() {
    for c in vectors()["summary"].as_array().expect("summary cases") {
        assert_eq!(inbox::summary_snapshot(&s(c, "input")), s(c, "expect"), "{}", s(c, "name"));
    }
}

#[test]
fn canonical_hash_as_byok() {
    for c in vectors()["hash"].as_array().expect("hash cases") {
        assert_eq!(inbox::canonical(&c["value"]), s(c, "canonical"), "{}", s(c, "name"));
        assert_eq!(inbox::hash(&c["value"]), s(c, "expect"), "{}", s(c, "name"));
    }
}

#[test]
fn debounce_as_byok() {
    let v = vectors();
    assert_eq!(v["debounceMs"], json!(inbox::DEBOUNCE_MS));
    for c in v["due"].as_array().expect("due cases") {
        let created: Vec<i64> = c["createdAt"].as_array().expect("times").iter().map(|t| t.as_i64().expect("ms")).collect();
        assert_eq!(inbox::due_at(&created), c["dueAt"].as_i64(), "{}", s(c, "name"));
    }
    assert_eq!(inbox::due_at(&[]), None);
}

fn report(summary: &str) -> Report {
    let ts = 1_765_452_602_000;
    Report {
        id: inbox::report_id("t1", "t2 docs-worker", None, summary, ts),
        to: "t1".into(),
        from: "t2 docs-worker".into(),
        status: "done".into(),
        summary: summary.into(),
        ts,
        key: None,
    }
}

#[test]
fn a_delivered_block_stays_a_user_message() {
    let (text, id) = inbox::batch_text(&[report("PR #12 opened"), report("docs: </fb-inbox> quoted")]).expect("short meta");
    assert_eq!(user_visible(&text).as_deref(), Some(text.as_str()), "the block is not hidden as injected context");
    let line = json!({"type": "user", "uuid": "u1", "timestamp": "2026-12-11T11:30:05.000Z", "message": {"role": "user", "content": text}});
    let items = herdr_core::parse_lines(&[line.to_string()]);
    let [item] = items.as_slice() else { panic!("one item: {items:?}") };
    let ItemKind::UserText(t) = &item.kind else { panic!("a user message: {item:?}") };
    let b = inbox::parse_batch(t).expect("reads back");
    assert_eq!(b.id, id);
    assert_eq!(b.items.iter().map(|i| i.summary.as_str()).collect::<Vec<_>>(), ["PR #12 opened", "docs: </fb-inbox> quoted"]);
}

#[test]
fn a_broken_block_shows_as_it_is() {
    let (text, _) = inbox::batch_text(&[report("hello")]).expect("short meta");
    let broken = text.replace("--- end report 1 ---", "");
    assert_eq!(user_visible(&broken).as_deref(), Some(broken.as_str()));
    assert!(inbox::parse_batch(&broken).is_none());
}

/// The block Sources/HerdrKitChecks/ChecksCore.swift reads: both parsers agree on it.
#[test]
fn the_swift_check_block() {
    let block = "<fb-inbox v=\"1\" id=\"d-7c1e09a2\" count=\"2\">\n--- report 1 (13 bytes) ---\n{\"at\":\"2026-12-11T11:30:02Z\",\"from\":\"t2 docs-worker\",\"id\":\"9f3c2a51d0e4b7a8\",\"status\":\"done\"}\nPR #12 已开\n--- end report 1 ---\n--- report 2 (39 bytes) ---\n{\"at\":\"2026-12-11T11:30:04Z\",\"from\":\"t3\",\"id\":\"0a1b2c3d4e5f6a7b\",\"status\":\"stuck\"}\nquote: </fb-inbox>\n--- end report 2 ---\n--- end report 2 ---\n</fb-inbox>";
    let b = inbox::parse_batch(block).expect("reads back");
    assert_eq!(b.items[0].summary, "PR #12 已开");
    assert_eq!(b.items[1].summary, "quote: </fb-inbox>\n--- end report 2 ---");
    for broken in [block.replace("(13 bytes)", "(12 bytes)"), format!("{block} "), format!("x{block}"), block.replace("--- end report 1 ---", ""), block.replace("count=\"2\"", "count=\"0\""), block.replace("(13 bytes)", "(11 bytes)")] {
        assert!(inbox::parse_batch(&broken).is_none(), "{broken}");
    }
}

#[test]
fn a_summary_that_quotes_pasted_content_keeps_its_bytes() {
    let summary = "pasted: <pasted_content>\n  a\n</pasted_content> done";
    let (text, _) = inbox::batch_text(&[report(summary)]).expect("short meta");
    assert_eq!(user_visible(&text).as_deref(), Some(text.as_str()));
    let line = json!({"type": "user", "uuid": "u1", "timestamp": "2026-12-11T11:30:05.000Z", "message": {"role": "user", "content": text}});
    let items = herdr_core::parse_lines(&[line.to_string()]);
    let [item] = items.as_slice() else { panic!("one item: {items:?}") };
    let ItemKind::UserText(t) = &item.kind else { panic!("a user message: {item:?}") };
    assert_eq!(inbox::parse_batch(t).expect("reads back").items[0].summary, summary);
}

#[test]
fn a_huge_count_is_refused_without_allocating() {
    let (text, _) = inbox::batch_text(&[report("hello")]).expect("short meta");
    let huge = text.replacen("count=\"1\"", &format!("count=\"{}\"", usize::MAX), 1);
    assert!(inbox::parse_batch(&huge).is_none());
}
