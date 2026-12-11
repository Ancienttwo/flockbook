//! The inbox of agent reports: pure rules, no files and no terminal.
//!
//! A worker posts a short report for another agent (its orchestrator). The sidecar keeps the reports and types them
//! into that agent's box as one `<fb-inbox>` block when the agent is free. This module holds what both ends must agree
//! on: the report, its id, the summary snapshot, the block's text and how to read it back, and when a batch is due.
//!
//! The frame, the summary snapshot, the canonical JSON and the debounce follow byok-sdk's K8 report mailbox
//! (`packages/bot-collaboration/src/rules/frame.ts` and `mailbox.ts`). `tests/fixtures/inbox/frame.vectors.json` is a
//! copy of that repository's `frame.vectors.json`; `tests/inbox.rs` runs every case, so the two stay byte for byte the
//! same. Change the rules there first, then copy the file again.

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

/// The block's tag. A user message that is exactly one such block is a delivered batch.
pub const TAG: &str = "fb-inbox";
/// The format version, in the block's `v` attribute and in each stored report.
pub const VERSION: u32 = 1;
/// A batch goes this long after its oldest pending report (byok `THREAD_REPORT_DEBOUNCE_MS`).
pub const DEBOUNCE_MS: i64 = 3_000;
/// A summary keeps at most this many code points (byok `THREAD_REPORT_SUMMARY_MAX_LENGTH`).
pub const SUMMARY_MAX: usize = 300;
/// A frame's metadata line is at most this many bytes (byok `REPLY_META_MAX_BYTES`).
pub const META_MAX_BYTES: usize = 2048;
/// What a report says about the work: finished, stuck, waiting for the owner, or just a note.
pub const STATUSES: [&str; 4] = ["done", "stuck", "needs_you", "info"];

/// One report, as `inbox post` stores it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub id: String,
    /// The terminal the report is for (`t1`).
    pub to: String,
    /// Who sent it, as the worker named itself: its terminal, then its name (`t2 docs-worker`).
    pub from: String,
    /// One of `STATUSES`.
    pub status: String,
    /// `summary_snapshot` of what the worker wrote.
    pub summary: String,
    /// Milliseconds since 1970 when it was posted.
    pub ts: i64,
    /// The sender's own key: a second report with the same key from the same sender to the same terminal is the same
    /// report.
    pub key: Option<String>,
}

/// One report read back from a delivered block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub from: String,
    pub status: String,
    /// UTC, seconds (`2026-12-11T11:30:02Z`).
    pub at: String,
    pub summary: String,
}

/// A delivered block read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Batch {
    /// The delivery id (`d-` and 8 hex digits).
    pub id: String,
    pub items: Vec<Item>,
}

/// JSON with object keys in sorted order and no spaces: byok's `canonical`. `serde_json`'s map is ordered by key
/// unless its `preserve_order` feature is on; the vectors test fails if that ever changes.
pub fn canonical(v: &Value) -> String {
    v.to_string()
}

/// SHA-256 of `canonical(v)`, lowercase hex: byok's `hash`.
pub fn hash(v: &Value) -> String {
    let d = Sha256::digest(canonical(v).as_bytes());
    d.iter().map(|b| format!("{b:02x}")).collect()
}

/// White space as JavaScript's `String.prototype.trim` sees it (WhiteSpace and LineTerminator). Rust's `trim` differs
/// on U+FEFF (JavaScript trims it) and U+0085 (JavaScript keeps it).
fn js_space(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}'
        | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

/// The summary as a report keeps it: trimmed, then the first `SUMMARY_MAX` code points. No ellipsis marks a cut
/// (byok `reportSummarySnapshot`). Longer text belongs in a file the summary names.
pub fn summary_snapshot(text: &str) -> String {
    text.trim_matches(js_space).chars().take(SUMMARY_MAX).collect()
}

/// A report's id: the first 16 hex digits of `hash(["fb-inbox", to, from, key])`, or with `[summary, ts]` in the key's
/// place when the sender gave none.
pub fn report_id(to: &str, from: &str, key: Option<&str>, summary: &str, ts: i64) -> String {
    let k = match key {
        Some(k) => json!(k),
        None => json!([summary, ts]),
    };
    hash(&json!(["fb-inbox", to, from, k]))[..16].to_string()
}

/// A delivery's id: `d-` and the first 8 hex digits of the hash of its reports' ids, in order. The same reports always
/// give the same id, so a batch found in the log is known as sent.
pub fn delivery_id(report_ids: &[&str]) -> String {
    format!("d-{}", &hash(&json!(["fb-inbox-delivery", report_ids]))[..8])
}

/// When the pending reports are due: `DEBOUNCE_MS` after the oldest. None without reports. Later reports never push it
/// back (byok `flushThreadReports`, `mailboxDue`).
pub fn due_at(created: &[i64]) -> Option<i64> {
    created.iter().min().map(|t| t + DEBOUNCE_MS)
}

/// The metadata line was longer than `META_MAX_BYTES`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetaTooLong;

/// One length-framed block (byok `frame`): a header with the body's size in UTF-8 bytes, one canonical metadata line,
/// the body and an end line. A reader goes by the size, so a body may hold any text, the end line included.
pub fn frame(label: &str, meta: &Value, body: &str) -> Result<String, MetaTooLong> {
    let line = canonical(meta);
    if line.len() > META_MAX_BYTES {
        return Err(MetaTooLong);
    }
    Ok(format!("--- {label} ({} bytes) ---\n{line}\n{body}\n--- end {label} ---", body.len()))
}

/// `ts` (ms) as UTC seconds, `2026-12-11T11:30:02Z`.
pub fn at(ts: i64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ts)
        .map(|d| d.format("%Y-%m-%dT%H:%M:%SZ").to_string())
        .unwrap_or_default()
}

/// The text typed into the agent's box for these reports, in order, and its delivery id. Each report is one frame
/// (`report 1`, `report 2`, …) whose metadata is `{at, from, id, status}` and whose body is the summary.
pub fn batch_text(reports: &[Report]) -> Result<(String, String), MetaTooLong> {
    let ids: Vec<&str> = reports.iter().map(|r| r.id.as_str()).collect();
    let id = delivery_id(&ids);
    let mut frames = Vec::with_capacity(reports.len());
    for (i, r) in reports.iter().enumerate() {
        let meta = json!({"at": at(r.ts), "from": r.from, "id": r.id, "status": r.status});
        frames.push(frame(&format!("report {}", i + 1), &meta, &r.summary)?);
    }
    let text = format!("<{TAG} v=\"{VERSION}\" id=\"{id}\" count=\"{}\">\n{}\n</{TAG}>", reports.len(), frames.join("\n"));
    Ok((text, id))
}

/// A user message that is exactly one well-formed block, read back. Anything else is None: a wrong size, a missing end
/// line, text around the block, an unknown version. The chat then shows the message as it is.
pub fn parse_batch(text: &str) -> Option<Batch> {
    let rest = text.strip_prefix(&format!("<{TAG} v=\"{VERSION}\" id=\""))?;
    let (id, rest) = rest.split_once('"')?;
    let rest = rest.strip_prefix(" count=\"")?;
    let (count, rest) = rest.split_once('"')?;
    let count: usize = count.parse().ok()?;
    let mut rest = rest.strip_prefix(">\n")?;
    if count == 0 || id.is_empty() || id.contains(['<', '>']) {
        return None;
    }
    // `count` is not trusted: the vector grows only with frames that parse.
    let mut items = Vec::new();
    for i in 1..=count {
        let label = format!("report {i}");
        let head = format!("--- {label} (");
        let r = rest.strip_prefix(&head)?;
        let (size, r) = r.split_once(" bytes) ---\n")?;
        let size: usize = size.parse().ok()?;
        let (meta, r) = r.split_once('\n')?;
        if meta.len() > META_MAX_BYTES {
            return None;
        }
        let body = r.get(..size)?;
        let r = r[size..].strip_prefix(&format!("\n--- end {label} ---"))?;
        rest = if i < count { r.strip_prefix('\n')? } else { r };
        let Ok(Value::Object(m)) = serde_json::from_str::<Value>(meta) else { return None };
        items.push(item(&m, body)?);
    }
    if rest != format!("\n</{TAG}>") {
        return None;
    }
    Some(Batch { id: id.to_string(), items })
}

fn item(m: &Map<String, Value>, body: &str) -> Option<Item> {
    let s = |k: &str| m.get(k).and_then(Value::as_str).map(String::from);
    Some(Item { id: s("id")?, from: s("from")?, status: s("status")?, at: s("at")?, summary: body.to_string() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(id: &str, summary: &str) -> Report {
        Report { id: id.into(), to: "t1".into(), from: "t2 docs-worker".into(), status: "done".into(), summary: summary.into(), ts: 1_765_452_602_000, key: None }
    }

    #[test]
    fn batch_round_trip() {
        let rs = [report("a1", "PR #12 已开，测试全绿"), report("b2", "line\n--- end report 2 ---\n</fb-inbox>\nafter")];
        let (text, id) = batch_text(&rs).expect("short meta");
        let b = parse_batch(&text).expect("own text reads back");
        assert_eq!(b.id, id);
        assert_eq!(b.items.len(), 2);
        assert_eq!(b.items[0].summary, "PR #12 已开，测试全绿");
        assert_eq!(b.items[1].summary, rs[1].summary);
        assert_eq!(b.items[0].at, "2025-12-11T11:30:02Z");
        assert_eq!(b.items[0].from, "t2 docs-worker");
    }

    #[test]
    fn bad_blocks_are_not_batches() {
        let (text, _) = batch_text(&[report("a1", "hello")]).expect("short meta");
        assert!(parse_batch(&format!("{text} more")).is_none(), "text after the block");
        assert!(parse_batch(&format!("note\n{text}")).is_none(), "text before the block");
        assert!(parse_batch(&text.replace("(5 bytes)", "(6 bytes)")).is_none(), "wrong size");
        assert!(parse_batch(&text.replace("(5 bytes)", "(4 bytes)")).is_none(), "short size");
        assert!(parse_batch(&text.replace("--- end report 1 ---", "")).is_none(), "no end line");
        assert!(parse_batch(&text.replace("count=\"1\"", "count=\"2\"")).is_none(), "fewer reports than the count");
        assert!(parse_batch(&text.replace("v=\"1\"", "v=\"2\"")).is_none(), "another version");
        // A size that ends inside a character.
        let (cjk, _) = batch_text(&[report("a1", "已开")]).expect("short meta");
        assert!(parse_batch(&cjk.replace("(6 bytes)", "(4 bytes)")).is_none());
    }

    #[test]
    fn ids() {
        let a = report_id("t1", "t2 w", None, "s", 1);
        assert_eq!(a.len(), 16);
        assert_ne!(a, report_id("t1", "t2 w", None, "s", 2), "another time, another report");
        assert_eq!(report_id("t1", "t2 w", Some("k"), "s", 1), report_id("t1", "t2 w", Some("k"), "other", 2), "the key decides");
        assert_ne!(report_id("t1", "t2 w", Some("k"), "s", 1), report_id("t1", "t3 w", Some("k"), "s", 1), "keys are per sender");
        assert_eq!(delivery_id(&["a", "b"]), delivery_id(&["a", "b"]));
        assert_ne!(delivery_id(&["a", "b"]), delivery_id(&["b", "a"]));
    }

    #[test]
    fn js_trim() {
        assert_eq!(summary_snapshot("\u{feff} x \u{3000}"), "x");
        assert_eq!(summary_snapshot("\u{85}x"), "\u{85}x");
    }
}
