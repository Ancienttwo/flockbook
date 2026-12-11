//! `inbox`: reports that worker agents leave for another agent (its orchestrator), kept as files until that agent is
//! free, then typed into its box as one `<fb-inbox>` block (`herdr_core::inbox`). The sidecar keeps no process: the mod
//! asks `inbox deliver` on its own timer, and `deliver` checks everything again before it types.
//!
//! `<home>/flockbook/inbox/v1/<session>/<to>/`:
//!   pending/<ts>-<id>.json      one report each, until it goes out
//!   delivered/<ts>-<id>.json    one batch each that went out (the newest `KEEP_DELIVERED`)
//!   attempt.json                the batch of a send that was not confirmed: the next `deliver` looks for it in the log
//!   tmp/                        files are written here, then renamed
//!   lock                        held while `deliver` or `post` changes the folder
//!
//! `<session>`: a hash of herdr-core's socket path, so two sessions with a `t1` each keep two inboxes. `inbox hint`
//! puts it in the worker's command, as the worker's own environment may name herdr-core another way.

use herdr_core::inbox::{self, Report};
use herdr_core::AgentStatus;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

/// The delivered batches kept per terminal; `deliver` removes older ones.
pub const KEEP_DELIVERED: usize = 200;
/// How much of the end of the agent's log `deliver` reads to find a batch it sent but could not confirm.
pub const LOG_TAIL: u64 = 512 * 1024;

/// One stored report: the report and the agent it was posted for (its kind and process then).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Stored {
    pub v: u32,
    pub id: String,
    pub to: String,
    pub from: String,
    pub status: String,
    pub summary: String,
    pub ts: i64,
    #[serde(default)]
    pub key: Option<String>,
    /// The agent kind in `to` when the report was posted (`claude`, `codex`, …).
    #[serde(default)]
    pub kind: Option<String>,
    /// Its process (`<pid>@<created_ms>`). Another process there now gets nothing: the report was for that agent.
    #[serde(default)]
    pub process: Option<String>,
}

impl Stored {
    pub fn report(&self) -> Report {
        Report { id: self.id.clone(), to: self.to.clone(), from: self.from.clone(), status: self.status.clone(), summary: self.summary.clone(), ts: self.ts, key: self.key.clone() }
    }
}

/// One batch that went out.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Delivered {
    pub v: u32,
    pub id: String,
    pub ts: i64,
    pub reports: Vec<Stored>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Attempt {
    id: String,
    ts: i64,
    reports: Vec<String>,
}

/// `<home>/flockbook/inbox/v1/<session>`.
pub fn session_dir(flockbook_dir: &Path, session: &str) -> PathBuf {
    flockbook_dir.join("inbox").join(format!("v{}", inbox::VERSION)).join(session)
}

/// The session key of herdr-core's socket path.
pub fn session_key(socket_path: &str) -> String {
    crate::protocol::fnv1a(socket_path)
}

/// A key or terminal used as a folder name: letters, digits, `-`, `_` and `.` only, and not `.` or `..`.
pub fn safe_name(s: &str) -> bool {
    !s.is_empty() && s != "." && s != ".." && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Writes `data` to `inbox/sub/name` through `inbox/tmp`, so a reader never sees half a file. `inbox`: one terminal's
/// folder; `sub`: "" for the folder itself.
fn write_atomic(inbox: &Path, sub: &str, name: &str, data: &[u8]) -> std::io::Result<()> {
    let tmp_dir = inbox.join("tmp");
    let dir = inbox.join(sub);
    fs::create_dir_all(&tmp_dir)?;
    fs::create_dir_all(&dir)?;
    let tmp = tmp_dir.join(format!("{name}.{}", std::process::id()));
    {
        let mut f = File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, dir.join(name))
}

/// The folder's lock, or None while another `deliver` or `post` still holds it after about a second. It is released
/// when the file closes (also when the process ends). The short retry covers a lock held for a moment, as by a child
/// process between its fork and its exec.
fn try_lock(dir: &Path) -> std::io::Result<Option<File>> {
    fs::create_dir_all(dir)?;
    let f = OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("lock"))?;
    for _ in 0..20 {
        match f.try_lock() {
            Ok(()) => return Ok(Some(f)),
            Err(fs::TryLockError::WouldBlock) => std::thread::sleep(std::time::Duration::from_millis(50)),
            Err(fs::TryLockError::Error(e)) => return Err(e),
        }
    }
    Ok(None)
}

/// The JSON files in `dir`, oldest name first.
fn files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> =
        fs::read_dir(dir).map(|rd| rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x == "json")).collect()).unwrap_or_default();
    v.sort();
    v
}

fn read<T: for<'de> Deserialize<'de>>(p: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(p).ok()?).ok()
}

/// The pending reports for one terminal, oldest first.
pub fn pending(dir: &Path) -> Vec<Stored> {
    files(&dir.join("pending")).iter().filter_map(|p| read(p)).collect()
}

/// The delivered batches for one terminal, newest first.
pub fn delivered(dir: &Path) -> Vec<Delivered> {
    let mut v: Vec<Delivered> = files(&dir.join("delivered")).iter().filter_map(|p| read(p)).collect();
    v.reverse();
    v
}

/// What `post` checks about the target terminal before it keeps a report.
pub struct Target {
    pub kind: Option<String>,
    pub process: Option<String>,
}

/// Keeps a report for `to`. The answer: the report's id, and whether the same report was already there (then nothing
/// changed). Err: the error line's code and message.
#[allow(clippy::too_many_arguments)]
pub fn post(dir: &Path, to: &str, from: &str, status: &str, summary: &str, key: Option<&str>, target: &Target, now: i64) -> Result<(String, bool), (&'static str, String)> {
    if !inbox::STATUSES.contains(&status) {
        return Err(("usage", format!("--status is one of {}", inbox::STATUSES.join(", "))));
    }
    let summary = inbox::summary_snapshot(summary);
    if summary.is_empty() {
        return Err(("usage", "--summary is empty".into()));
    }
    if from.trim().is_empty() {
        return Err(("usage", "--from is empty".into()));
    }
    let id = inbox::report_id(to, from, key, &summary, now);
    let Some(_lock) = try_lock(dir).map_err(|e| ("store", format!("cannot write the inbox: {e}")))? else {
        return Err(("busy", "the inbox is being delivered; post again".into()));
    };
    if pending(dir).iter().any(|r| r.id == id) || delivered(dir).iter().any(|d| d.reports.iter().any(|r| r.id == id)) {
        return Ok((id, true));
    }
    let s = Stored {
        v: inbox::VERSION,
        id: id.clone(),
        to: to.into(),
        from: from.into(),
        status: status.into(),
        summary,
        ts: now,
        key: key.map(String::from),
        kind: target.kind.clone(),
        process: target.process.clone(),
    };
    // A report that no block can hold would stop every later one for this terminal.
    if inbox::batch_text(&[s.report()]).is_err() {
        return Err(("usage", "--from is too long for a report".into()));
    }
    let data = serde_json::to_vec(&s).map_err(|e| ("store", e.to_string()))?;
    write_atomic(dir, "pending", &format!("{now:013}-{id}.json"), &data).map_err(|e| ("store", format!("cannot write the inbox: {e}")))?;
    Ok((id, false))
}

/// What `deliver` needs from herdr-core and the agent's log. `cli` gives the live one; tests give a fake.
pub trait Agent {
    /// The agent in the terminal now: its status, kind and process. None: no agent there.
    fn now(&mut self) -> Option<(AgentStatus, String, Option<String>)>;
    /// Whether the end of the agent's log holds `needle`.
    fn log_has(&mut self, needle: &str) -> bool;
    /// Types `text` (`cards::send`, with the agent kind the reports were posted for). The `done` line's `result`.
    fn send(&mut self, text: &str, kind: Option<&str>) -> String;
}

/// One `deliver` for one terminal. The answer line: `delivered {id, count}`, `wait {ms}`, `none`, `changed`, or
/// `not_sent {result}` (pending kept).
pub fn deliver(dir: &Path, agent: &mut dyn Agent, now: i64) -> Value {
    let line = |result: &str, extra: Value| {
        let mut l = json!({"type": "inbox_deliver", "result": result});
        if let (Some(o), Some(x)) = (l.as_object_mut(), extra.as_object()) {
            o.extend(x.clone());
        }
        l
    };
    let _lock = match try_lock(dir) {
        Ok(Some(l)) => l,
        Ok(None) => return line("wait", json!({"ms": inbox::DEBOUNCE_MS})),
        Err(e) => return line("not_sent", json!({"why": format!("cannot open the inbox: {e}")})),
    };
    let mut reports = pending(dir);
    // A send that was not confirmed: if the agent's log shows its batch, it went out after all.
    if let Some(a) = read::<Attempt>(&dir.join("attempt.json")) {
        if agent.log_has(&a.id) {
            let sent: Vec<Stored> = reports.iter().filter(|r| a.reports.contains(&r.id)).cloned().collect();
            // Not recorded: the attempt stays, so the next deliver finds the batch in the log again and types nothing.
            if let Err(e) = settle(dir, &a.id, a.ts, &sent) {
                return line("not_sent", json!({"id": a.id, "why": format!("cannot record the delivery: {e}")}));
            }
            reports.retain(|r| !a.reports.contains(&r.id));
        }
        let _ = fs::remove_file(dir.join("attempt.json"));
    }
    if reports.is_empty() {
        return line("none", json!({}));
    }
    let created: Vec<i64> = reports.iter().map(|r| r.ts).collect();
    let due = inbox::due_at(&created).unwrap_or(now);
    if due > now {
        return line("wait", json!({"ms": due - now}));
    }
    let Some((status, kind, process)) = agent.now() else { return line("changed", json!({"why": "no agent in this terminal now"})) };
    // Only an agent that said it is idle or done. hc reports no state until the program does: unknown is not idle.
    if !matches!(status, AgentStatus::Idle | AgentStatus::Done) {
        return line("wait", json!({"ms": inbox::DEBOUNCE_MS, "status": status.as_str()}));
    }
    // A report goes only to the agent that was there when it was posted. The others stay for theirs.
    reports.retain(|r| r.process.as_ref().is_none_or(|p| Some(p) == process.as_ref()) && r.kind.as_deref().is_none_or(|k| k == kind));
    if reports.is_empty() {
        return line("changed", json!({"why": "the reports are for another agent than the one in this terminal now; they stay"}));
    }
    let first = &reports[0];
    let batch: Vec<Report> = reports.iter().map(Stored::report).collect();
    let (text, id) = match inbox::batch_text(&batch) {
        Ok(x) => x,
        Err(_) => return line("not_sent", json!({"why": "a report's metadata is too long"})),
    };
    let attempt = Attempt { id: id.clone(), ts: now, reports: reports.iter().map(|r| r.id.clone()).collect() };
    if let Ok(d) = serde_json::to_vec(&attempt) {
        let _ = write_atomic(dir, "", "attempt.json", &d);
    }
    let result = agent.send(&text, first.kind.as_deref());
    match result.as_str() {
        "sent" => match settle(dir, &id, now, &reports) {
            Ok(()) => {
                let _ = fs::remove_file(dir.join("attempt.json"));
                line("delivered", json!({"id": id, "count": reports.len()}))
            }
            // Typed but not recorded: the attempt stays, and the next deliver settles it from the log.
            Err(e) => line("not_sent", json!({"id": id, "send": result, "why": format!("cannot record the delivery: {e}")})),
        },
        // It may still arrive: the next deliver looks for the batch in the log before it types again.
        "unconfirmed" => line("not_sent", json!({"id": id, "send": result})),
        _ => {
            let _ = fs::remove_file(dir.join("attempt.json"));
            line("not_sent", json!({"id": id, "send": result}))
        }
    }
}

/// Records `sent` as delivered batch `id` and removes them from pending; keeps the newest `KEEP_DELIVERED` batches.
/// An error leaves pending as it was.
fn settle(dir: &Path, id: &str, ts: i64, sent: &[Stored]) -> std::io::Result<()> {
    if sent.is_empty() {
        return Ok(());
    }
    let d = Delivered { v: inbox::VERSION, id: id.into(), ts, reports: sent.to_vec() };
    let data = serde_json::to_vec(&d).map_err(std::io::Error::other)?;
    write_atomic(dir, "delivered", &format!("{ts:013}-{id}.json"), &data)?;
    for p in files(&dir.join("pending")) {
        if read::<Stored>(&p).is_some_and(|r| sent.iter().any(|s| s.id == r.id)) {
            let _ = fs::remove_file(p);
        }
    }
    let old = files(&dir.join("delivered"));
    for p in old.iter().take(old.len().saturating_sub(KEEP_DELIVERED)) {
        let _ = fs::remove_file(p);
    }
    Ok(())
}

/// `inbox list --to`: the pending reports, then the delivered ones, newest batch first (at most `limit` batches).
pub fn list(dir: &Path, limit: usize) -> Vec<Value> {
    let item = |r: &Stored, delivery: Option<&str>| {
        json!({"type": "inbox_item", "id": r.id, "from": r.from, "status": r.status, "summary": r.summary, "ts": r.ts, "pending": delivery.is_none(), "delivery": delivery})
    };
    let mut out: Vec<Value> = pending(dir).iter().map(|r| item(r, None)).collect();
    for d in delivered(dir).iter().take(limit) {
        out.extend(d.reports.iter().map(|r| item(r, Some(&d.id))));
    }
    out
}

/// `inbox list --counts`: one line per terminal with pending reports, with when they are due.
pub fn counts(session_dir: &Path) -> Vec<Value> {
    let mut tos: Vec<PathBuf> = fs::read_dir(session_dir).map(|rd| rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.is_dir()).collect()).unwrap_or_default();
    tos.sort();
    tos.iter()
        .filter_map(|d| {
            let to = d.file_name()?.to_str()?.to_string();
            let p = pending(d);
            let due = inbox::due_at(&p.iter().map(|r| r.ts).collect::<Vec<_>>())?;
            Some(json!({"type": "inbox_count", "to": to, "pending": p.len(), "due_at": due}))
        })
        .collect()
}

/// Whether the last `bytes` of `log` hold `needle`.
pub fn tail_has(log: &Path, needle: &str, bytes: u64) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = File::open(log) else { return false };
    let size = f.metadata().map(|m| m.len()).unwrap_or(0);
    if f.seek(SeekFrom::Start(size.saturating_sub(bytes))).is_err() {
        return false;
    }
    let mut buf = Vec::new();
    if f.read_to_end(&mut buf).is_err() {
        return false;
    }
    memchr::memmem::find(&buf, needle.as_bytes()).is_some()
}

/// The shell command a worker runs to post a report for `to`, with this helper's absolute path, the herdr-app home and
/// the session key, so it reaches the same inbox from the worker's terminal.
pub fn hint(exe: &Path, home: &str, session: &str, to: &str) -> String {
    let q = |s: &str| format!("'{}'", s.replace('\'', r"'\''"));
    format!(
        "{} inbox post --home {} --session {} --to {} --status done --summary {}",
        q(&exe.to_string_lossy()),
        q(home),
        q(session),
        q(to),
        q("<one line: what is done or what you need; put details in a file and name it>")
    )
}
