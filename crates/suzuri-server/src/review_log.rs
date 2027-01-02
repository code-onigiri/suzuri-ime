use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Write};
use std::path::PathBuf;

use suzuri_ime_core::keysym;

use crate::debug_log::{self, json_string};
use crate::protocol::{extract_bool, extract_str, extract_u64};

const USAGE: &str = "suzuri-server review-log [PATH...] [--last N] [--json]";

#[derive(Default)]
struct Summary {
    events: usize,
    key_events: usize,
    commits: usize,
    selections: usize,
    non_top_1: usize,
    zero_candidates: usize,
    skipped_lines: usize,
    latencies: Vec<u64>,
    non_top_commits: HashMap<(String, u64), usize>,
    undos: Vec<Undo>,
    cancellations: Vec<(u64, String)>,
    recent: VecDeque<String>,
    sessions: HashMap<u64, Session>,
}

#[derive(Default)]
struct Session {
    last_commit: Option<String>,
    pending_undo: Option<usize>,
}

struct Undo {
    sid: u64,
    before: Option<String>,
    replacement: Option<String>,
}

impl Summary {
    fn add(&mut self, line: &str, last: usize) {
        let (Some(sid), Some(op)) = (extract_u64(line, "sid"), extract_str(line, "op")) else {
            self.skipped_lines += 1;
            return;
        };
        if !line.starts_with('{') || !line.ends_with('}') || extract_u64(line, "ts_ms").is_none() {
            self.skipped_lines += 1;
            return;
        }
        self.events += 1;
        match op.as_str() {
            "key" => self.key_events += 1,
            "select" => (),
            "focus_in" | "focus_out" | "close" | "reset" | "set_mode" | "toggle_latin"
            | "set_style" => {
                self.sessions.remove(&sid);
                return;
            }
            _ => return,
        }
        let number = |key| extract_u64(line, key).unwrap_or(0);
        let flag = |key| extract_bool(line, key).unwrap_or(false);
        let string = |key| extract_str(line, key).unwrap_or_default();
        let commit = string("commit");
        let preedit = string("preedit");
        let deleted = number("delete_surrounding_chars");
        let undo = extract_bool(line, "undo_commit").unwrap_or(deleted > 0);
        let miss = flag("zero_candidate_conversion");
        let preedit_before = string("preedit_before");
        let cand_count_before = number("cand_count_before");
        let cancelled = extract_bool(line, "cancelled").unwrap_or_else(|| {
            let sym = number("sym");
            let cancel_key = sym == u64::from(keysym::ESCAPE)
                || (flag("ctrl") && matches!(sym, 0x67 | 0x47));
            flag("handled")
                && cancel_key
                && (!preedit_before.is_empty() || cand_count_before > 0)
                && (preedit_before != preedit || cand_count_before != number("cand_count"))
        });
        let selection = extract_u64(line, "selected_rank").or_else(|| {
            (op == "select" && extract_bool(line, "selection_valid") != Some(false))
                .then(|| extract_u64(line, "index").map(|index| index.saturating_add(1)))
                .flatten()
        });
        let committed_rank =
            extract_u64(line, "committed_rank").unwrap_or(number("cand_cursor").saturating_add(1));
        let non_top =
            selection.is_some_and(|rank| rank > 1) || (!commit.is_empty() && committed_rank > 1);

        if let Some(latency) = extract_u64(line, "latency_us") {
            self.latencies.push(latency);
        }
        self.selections += usize::from(selection.is_some());
        self.non_top_1 += usize::from(non_top);
        self.zero_candidates += usize::from(miss);

        let session = self.sessions.entry(sid).or_default();
        if undo {
            let before = session.last_commit.take().and_then(|text| {
                let offset = usize::try_from(deleted).ok()?.checked_sub(1)?;
                text.char_indices()
                    .rev()
                    .nth(offset)
                    .map(|(start, _)| text[start..].to_owned())
            });
            session.pending_undo = Some(self.undos.len());
            self.undos.push(Undo {
                sid,
                before,
                replacement: None,
            });
        }
        if !commit.is_empty() {
            self.commits += 1;
            if committed_rank > 1 {
                *self
                    .non_top_commits
                    .entry((commit.clone(), committed_rank))
                    .or_default() += 1;
            }
            if let Some(index) = session.pending_undo.take() {
                self.undos[index].replacement = Some(commit.clone());
            }
            session.last_commit = Some(commit.clone());
        }
        if cancelled {
            self.cancellations.push((sid, preedit_before.clone()));
            if preedit.is_empty() && number("cand_count") == 0 {
                session.pending_undo = None;
            }
        }

        if last > 0 && (undo || cancelled || miss || selection.is_some() || !commit.is_empty()) {
            if self.recent.len() == last {
                self.recent.pop_front();
            }
            let kind = if undo {
                "undo/re-conversion"
            } else if cancelled {
                "cancel"
            } else if miss {
                "zero candidates"
            } else if !commit.is_empty() {
                "commit"
            } else {
                "select"
            };
            let text = if cancelled {
                preedit_before
            } else if !commit.is_empty() {
                commit
            } else {
                preedit
            };
            self.recent
                .push_back(format!("{} sid={sid} {kind}: {text:?}", number("ts_ms")));
        }
    }

    fn print(mut self, out: &mut impl Write, json: bool) -> io::Result<()> {
        let avg = if self.latencies.is_empty() {
            0.0
        } else {
            self.latencies.iter().map(|&n| n as f64).sum::<f64>() / self.latencies.len() as f64
        };
        self.latencies.sort_unstable();
        let p95 = self.latencies.len().saturating_mul(95).div_ceil(100);
        let p95 = self
            .latencies
            .get(p95.saturating_sub(1))
            .copied()
            .unwrap_or(0);
        let mut ranked: Vec<_> = self.non_top_commits.into_iter().collect();
        ranked.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        ranked.truncate(20);
        let totals = [
            ("events", self.events),
            ("key_events", self.key_events),
            ("commits", self.commits),
            ("candidate_selections", self.selections),
            ("non_top_1", self.non_top_1),
            ("undos", self.undos.len()),
            ("cancellations", self.cancellations.len()),
            ("zero_candidate_conversions", self.zero_candidates),
            ("skipped_lines", self.skipped_lines),
        ];
        if !json {
            for (name, value) in totals {
                writeln!(out, "{}: {value}", name.replace('_', " "))?;
            }
            writeln!(out, "latency (µs): avg {avg:.1}, p95 {p95}")?;
            writeln!(out, "\nTop non-top-1 commits:")?;
            for ((text, rank), count) in ranked {
                writeln!(out, "  {text:?} (rank {rank}, {count}×)")?;
            }
            writeln!(out, "\nUndo/re-conversion sequences:")?;
            for Undo {
                sid,
                before,
                replacement,
            } in self.undos
            {
                let label = |text: Option<String>| {
                    text.map_or_else(|| "(not recorded)".into(), |t| format!("{t:?}"))
                };
                writeln!(
                    out,
                    "  sid={sid}: {} → {}",
                    label(before),
                    label(replacement)
                )?;
            }
            writeln!(out, "\nCancelled preedits:")?;
            for (sid, text) in self.cancellations {
                writeln!(out, "  sid={sid}: {text:?}")?;
            }
            writeln!(out, "\nRecent notable events:")?;
            for event in self.recent {
                writeln!(out, "  {event}")?;
            }
            return Ok(());
        }

        write!(out, "{{\"totals\":{{")?;
        for (name, value) in totals {
            write!(out, "\"{name}\":{value},")?;
        }
        write!(
            out,
            "\"latency_avg_us\":{avg:.1},\"latency_p95_us\":{p95}}},\"top_non_top_1_commits\":["
        )?;
        let quoted = |value: &str| {
            let mut s = String::new();
            json_string(&mut s, value);
            s
        };
        for (i, ((text, rank), count)) in ranked.into_iter().enumerate() {
            if i > 0 {
                write!(out, ",")?;
            }
            write!(
                out,
                "{{\"commit\":{},\"rank\":{rank},\"count\":{count}}}",
                quoted(&text)
            )?;
        }
        write!(out, "],\"undo_sequences\":[")?;
        for (
            i,
            Undo {
                sid,
                before,
                replacement,
            },
        ) in self.undos.into_iter().enumerate()
        {
            if i > 0 {
                write!(out, ",")?;
            }
            let optional =
                |text: Option<String>| text.map_or_else(|| "null".into(), |t| quoted(&t));
            write!(
                out,
                "{{\"sid\":{sid},\"before\":{},\"replacement\":{}}}",
                optional(before),
                optional(replacement)
            )?;
        }
        write!(out, "],\"cancelled_preedits\":[")?;
        for (i, (sid, text)) in self.cancellations.into_iter().enumerate() {
            if i > 0 {
                write!(out, ",")?;
            }
            write!(out, "{{\"sid\":{sid},\"preedit\":{}}}", quoted(&text))?;
        }
        write!(out, "],\"recent_notable_events\":[")?;
        for (i, event) in self.recent.into_iter().enumerate() {
            if i > 0 {
                write!(out, ",")?;
            }
            write!(out, "{}", quoted(&event))?;
        }
        writeln!(out, "]}}")
    }
}

pub fn run(mut args: impl Iterator<Item = OsString>, out: &mut impl Write) -> Result<(), String> {
    let mut paths = Vec::new();
    let mut last = 20;
    let mut json = false;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--last") => {
                last = args
                    .next()
                    .and_then(|n| n.to_str()?.parse().ok())
                    .ok_or_else(|| "--last requires a non-negative integer".to_string())?;
            }
            Some("--json") => json = true,
            Some("--help" | "-h") => return writeln!(out, "{USAGE}").map_err(|e| e.to_string()),
            Some("--") => {
                paths.extend(args.map(PathBuf::from));
                break;
            }
            Some(flag) if flag.starts_with('-') => return Err(format!("unknown option: {flag}")),
            _ => paths.push(PathBuf::from(arg)),
        }
    }
    let use_default = paths.is_empty();
    if use_default {
        let path = debug_log::default_path()
            .ok_or_else(|| "no default log path; specify a path".to_string())?;
        paths.extend(
            (1..=debug_log::MAX_FILES)
                .rev()
                .map(|i| debug_log::rotated(&path, i)),
        );
        paths.push(path);
    }
    let mut summary = Summary::default();
    for path in paths {
        let file = match debug_log::open_for_review(&path) {
            Ok(file) => file,
            Err(e) if use_default && e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        for line in BufReader::new(file).lines() {
            match line {
                Ok(line) => summary.add(line.trim(), last),
                Err(e) if e.kind() == io::ErrorKind::InvalidData => summary.skipped_lines += 1,
                Err(e) => return Err(format!("{}: {e}", path.display())),
            }
        }
    }
    summary.print(out, json).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn reviews_ranked_commits_undos_cancellations_and_misses() {
        let dir = debug_log::TestDir::new();
        let path = dir.0.join("input.jsonl");
        fs::write(&path, concat!(
            r#"{"ts_ms":1,"sid":1,"op":"select","index":1,"commit":"写真","committed_rank":2,"latency_us":10}"#, "\n",
            r#"{"ts_ms":2,"sid":2,"op":"key","commit":"別","latency_us":20}"#, "\n",
            r#"{"ts_ms":3,"sid":1,"op":"key","delete_surrounding_chars":2,"preedit":"▽しゃしん","latency_us":30}"#, "\n",
            r#"{"ts_ms":4,"sid":1,"op":"key","commit":"写心","cand_cursor":2,"latency_us":40}"#, "\n",
            r#"{"ts_ms":5,"sid":1,"op":"key","sym":65307,"handled":true,"preedit_before":"▼仮","preedit":"▽かり","latency_us":50}"#, "\n",
            r#"{"ts_ms":6,"sid":1,"op":"key","zero_candidate_conversion":true,"latency_us":60}"#, "\n",
            r#"{"ts_ms":7,"sid":1,"op":"select","index":7,"selection_valid":false}"#, "\n",
            "{incomplete"
        )).unwrap();
        let args = [
            path.into_os_string(),
            "--json".into(),
            "--last".into(),
            "1".into(),
        ];
        let mut out = Vec::new();
        run(args.into_iter(), &mut out).unwrap();
        let out = String::from_utf8(out).unwrap();
        for expected in [
            r#""events":7,"key_events":5,"commits":3,"candidate_selections":1,"non_top_1":2,"undos":1,"cancellations":1,"zero_candidate_conversions":1,"skipped_lines":1,"latency_avg_us":35.0,"latency_p95_us":60"#,
            r#"{"commit":"写真","rank":2,"count":1}"#,
            r#"{"sid":1,"before":"写真","replacement":"写心"}"#,
            r#"{"sid":1,"preedit":"▼仮"}"#,
            r#""recent_notable_events":["6 sid=1 zero candidates:"#,
        ] {
            assert!(out.contains(expected), "{out}");
        }
    }

    #[test]
    fn reports_empty_input_and_rejects_missing_file_or_bad_last() {
        let dir = debug_log::TestDir::new();
        let path = dir.0.join("input.jsonl").into_os_string();
        let mut out = Vec::new();
        assert!(run([path.clone()].into_iter(), &mut out).is_err());
        assert!(run(["--last".into(), "-1".into()].into_iter(), &mut out).is_err());
        fs::write(&path, "").unwrap();
        run([path].into_iter(), &mut out).unwrap();
        assert!(String::from_utf8(out).unwrap().contains("events: 0\n"));
    }
}
