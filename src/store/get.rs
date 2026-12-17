//! `get`: one node, its breadcrumb and an outline of its children.

use std::collections::HashMap;

use chrono::NaiveDate;
use chrono_tz::Tz;
use rusqlite::{Connection, OptionalExtension, params};

use super::{NODE_COLS, ToolResult, ancestors, db_err, node_from_row, path_with_ids, require};
use crate::format::{child_line, clock, earliest, header_line, today_in};
use crate::model::{DEFAULT_USER, Node, NodeId, ROOT_ID, Status};
use crate::tools::args::GetArgs;

const MAX_DEPTH: i64 = 10;
/// Cap on outline lines so a huge subtree stays cheap to read.
const MAX_LINES: usize = 60;
/// Furthest outline line a page may start at.
const MAX_OFFSET: i64 = 100_000;
/// Events shown by `history: true`, newest first.
const HISTORY_LINES: i64 = 10;

pub fn get(conn: &Connection, args: GetArgs, tz: Tz) -> ToolResult {
    let today = today_in(tz);
    let id = match &args.id {
        Some(i) => i.parse()?,
        None => ROOT_ID,
    };
    let depth = match &args.depth {
        Some(d) => d.parse("depth")?.clamp(1, MAX_DEPTH),
        None => 1,
    };
    let offset = match &args.offset {
        Some(o) => {
            let o = o.parse("offset")?;
            if !(0..=MAX_OFFSET).contains(&o) {
                return Err(format!("offset must be 0 to {MAX_OFFSET}."));
            }
            o as usize
        }
        None => 0,
    };
    let node = require(conn, id)?;
    if let Some(kind) = &args.document {
        return read_document(conn, &node, kind, args.document_version.as_ref(), tz);
    }
    if args.document_version.is_some() {
        return Err(
            "document_version goes with document: pass document: \"roadmap\" or \"takeaway\" too."
                .to_string(),
        );
    }

    let above = ancestors(conn, id)?;
    let above_due = above
        .iter()
        .fold(None, |acc, a| earliest(acc, a.due_at.as_deref()));
    let mut out = vec![header_line(&node, today, above_due)];
    if node.parent_id.is_some() {
        let path = path_with_ids(&above, args.full_paths.unwrap_or(false));
        out.push(if path.is_empty() {
            "(top level)".to_string()
        } else {
            path
        });
    }
    if let Some(line) = life_line(conn, &node, tz)? {
        out.push(line);
    }
    out.extend(super::links::get_lines(conn, id)?);
    let docs = super::documents::summaries(conn, id).map_err(db_err)?;
    if !docs.is_empty() {
        let list: Vec<String> = docs
            .iter()
            .map(|d| {
                format!(
                    "{} v{}{} ({}, {}, {} change{} since)",
                    d.kind,
                    d.current.version,
                    if d.versions > 1 {
                        format!(" of {}", d.versions)
                    } else {
                        String::new()
                    },
                    local_date(&d.current.created_at, tz),
                    super::documents::size(d.current.bytes),
                    d.changes_since,
                    if d.changes_since == 1 { "" } else { "s" }
                )
            })
            .collect();
        out.push(format!(
            "Documents: {}. Read one with get document: \"{}\".",
            list.join(", "),
            docs[0].kind
        ));
    }
    if let Some(line) = claim_line(&node, tz) {
        out.push(line);
    }
    if let Some(at) = &node.tracked_at {
        out.push(format!("Tracked since {}", local_date(at, tz)));
    }
    if let Some(rule) = node
        .recur
        .as_deref()
        .and_then(crate::recur::Rule::from_json)
    {
        out.push(format!("repeats {}", rule.describe()));
    }

    let (tree, deeper) = subtree(conn, id, depth)?;
    let mut outline = Outline {
        lines: Vec::new(),
        capped: 0,
        dropped: 0,
        today,
        skip: offset,
    };
    outline.walk(&tree, &node, 1, above_due);
    if offset == 0 && outline.lines.is_empty() && outline.capped == 0 && outline.dropped == 0 {
        out.push("  (no children)".to_string());
    }
    let next_offset = offset + outline.lines.len();
    out.append(&mut outline.lines);
    if outline.capped > 0 {
        out.push(format!(
            "(+{} more not shown. Pass offset: {} for the next page, or get a child.)",
            outline.capped, next_offset
        ));
    }
    if deeper > 0 {
        out.push(format!(
            "(+{deeper} more below depth {depth}. Pass a larger depth, or get a child.)"
        ));
    }
    if outline.dropped > 0 {
        out.push(format!("({} dropped not shown)", outline.dropped));
    }

    if offset == 0 && args.notes.unwrap_or(false) {
        let source: Option<String> = conn
            .query_row(
                "SELECT source FROM nodes WHERE id = ?1",
                params![id.0],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if let Some(s) = source {
            out.push("SOURCE (the user's words)".to_string());
            out.push(s);
        }
        let body: Option<String> = conn
            .query_row(
                "SELECT body FROM notes WHERE node_id = ?1",
                params![id.0],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?
            .filter(|b: &String| !b.is_empty());
        match body {
            Some(b) => {
                out.push("NOTES".to_string());
                out.push(b);
            }
            None => out.push("(no notes)".to_string()),
        }
    }
    if offset == 0 && args.history.unwrap_or(false) {
        out.push("HISTORY (newest first)".to_string());
        out.extend(history(conn, id, tz)?);
    }
    let later_step = match above.last() {
        Some(parent) if parent.ordered => super::children(conn, parent.id)?
            .into_iter()
            .find(|c| !c.status.is_closed())
            .is_some_and(|first| first.id != node.id),
        _ => false,
    };
    let action = crate::hints::Action::Read {
        node: &node,
        later_step,
    };
    if let Some(line) = crate::hints::hint(&action) {
        out.push(line);
    }
    let doc_state = crate::hints::DocState {
        node: &node,
        children: tree.get(&node.id).map_or(0, Vec::len),
        roadmap_behind: docs
            .iter()
            .find(|d| d.kind == "roadmap")
            .map(|d| d.changes_since),
        has_takeaway: docs.iter().any(|d| d.kind == "takeaway"),
    };
    if offset == 0
        && let Some(line) = crate::hints::document_hint(&doc_state)
    {
        out.push(line);
    }
    Ok(out.join("\n"))
}

/// `get` with `document`: a header line, then the page's HTML.
fn read_document(
    conn: &Connection,
    node: &Node,
    kind: &str,
    version: Option<&crate::model::NumArg>,
    tz: Tz,
) -> ToolResult {
    use super::documents::{self, DocKind};
    let kind = DocKind::parse(kind)?;
    let version = match version {
        Some(v) => {
            let v = v.parse("document_version")?;
            if v < 1 {
                return Err("document_version starts at 1.".to_string());
            }
            Some(v)
        }
        None => None,
    };
    let all = documents::versions(conn, node.id, kind).map_err(db_err)?;
    let Some((info, html)) = documents::read(conn, node.id, kind, version).map_err(db_err)? else {
        return Err(match (all.first(), version) {
            (None, _) => format!(
                "{} {} has no {} yet. Attach one with update document {{kind: \"{}\", html}}.",
                node.id,
                node.title,
                kind.as_str(),
                kind.as_str()
            ),
            (Some(latest), Some(v)) => format!(
                "{} has no {} v{v}; versions 1 to {} exist.",
                node.id,
                kind.as_str(),
                latest.version
            ),
            (Some(_), None) => "document not found.".to_string(),
        });
    };
    let changes = documents::changes_since(conn, node.id, info.event_id).map_err(db_err)?;
    let current = all.first().map_or(info.version, |l| l.version);
    Ok(format!(
        "{} {} {} v{} of {}{}: \"{}\" ({}, {}{}, {} change{} since)\n{}",
        node.id,
        node.title,
        kind.as_str(),
        info.version,
        current,
        if info.version == current {
            ", current"
        } else {
            ", older"
        },
        info.title,
        local_minute(&info.created_at, tz),
        documents::size(info.bytes),
        info.agent
            .as_deref()
            .map_or(String::new(), |a| format!(" by {a}")),
        changes,
        if changes == 1 { "" } else { "s" },
        html
    ))
}

/// The day of a stored UTC instant in the user's time zone, `2026-11-27`.
fn local_date(timestamp: &str, tz: Tz) -> String {
    match chrono::DateTime::parse_from_rfc3339(timestamp) {
        Ok(t) => t.with_timezone(&tz).date_naive().to_string(),
        Err(_) => timestamp.to_string(),
    }
}

/// `Created 2026-11-23 by opus-x. Claimed 2026-12-01 14:02 by sonnet-a. Done 2026-12-02 09:10
/// by sonnet-a, 19h 8m after first claim.` Built from `created_at`, `completed_at` and the
/// `created`, `claimed` and `status` events; parts that do not apply are left out.
fn life_line(conn: &Connection, node: &Node, tz: Tz) -> Result<Option<String>, String> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT at, agent, type, detail FROM events
             WHERE node_id = ?1 AND type IN ('created', 'claimed', 'status') ORDER BY id",
        )
        .map_err(db_err)?;
    let events: Vec<(String, Option<String>, String, Option<String>)> = stmt
        .query_map(params![node.id.0], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .and_then(|r| r.collect())
        .map_err(db_err)?;
    let completed_at: Option<String> = conn
        .query_row(
            "SELECT completed_at FROM nodes WHERE id = ?1",
            params![node.id.0],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    let by = |agent: &Option<String>| match agent {
        Some(a) if !a.is_empty() => format!(" by {a}"),
        _ => String::new(),
    };
    let mut parts = vec![format!(
        "Created {}{}.",
        local_date(&node.created_at, tz),
        events
            .iter()
            .find(|e| e.2 == "created")
            .map(|e| by(&e.1))
            .unwrap_or_default()
    )];
    // Renewals are logged as claims too; only a real (re)claim counts.
    let claims: Vec<_> = events
        .iter()
        .filter(|e| e.2 == "claimed" && !e.3.as_deref().is_some_and(|d| d.starts_with("renewed")))
        .collect();
    if let Some(last) = claims.last() {
        let count = if claims.len() > 1 {
            format!(" ({} claims)", claims.len())
        } else {
            String::new()
        };
        parts.push(format!(
            "Claimed {}{}{count}.",
            local_minute(&last.0, tz),
            by(&last.1)
        ));
    }
    let ending = |word: &str| {
        let suffix = format!("-> {word}");
        events
            .iter()
            .rev()
            .find(|e| e.2 == "status" && e.3.as_deref().is_some_and(|d| d.ends_with(&suffix)))
    };
    match node.status {
        Status::Done => {
            let event = ending("done");
            let at = completed_at.or_else(|| event.map(|e| e.0.clone()));
            if let Some(at) = at {
                let agent = event.map(|e| by(&e.1)).unwrap_or_default();
                let after = claims
                    .first()
                    .and_then(|c| elapsed(&c.0, &at))
                    .map(|d| format!(", {d} after first claim"))
                    .unwrap_or_default();
                parts.push(format!("Done {}{agent}{after}.", local_minute(&at, tz)));
            }
        }
        Status::Dropped => {
            if let Some(e) = ending("dropped") {
                parts.push(format!("Dropped {}{}.", local_date(&e.0, tz), by(&e.1)));
            }
        }
        _ => {}
    }
    Ok(Some(parts.join(" ")))
}

/// `2026-12-01 14:02` in the user's time zone.
fn local_minute(timestamp: &str, tz: Tz) -> String {
    match chrono::DateTime::parse_from_rfc3339(timestamp) {
        Ok(t) => t.with_timezone(&tz).format("%Y-%m-%d %H:%M").to_string(),
        Err(_) => timestamp.to_string(),
    }
}

/// `19h 8m`, `2d 3h`, `8m`, `under 1m`: the time from `from` to `to`.
fn elapsed(from: &str, to: &str) -> Option<String> {
    let a = chrono::DateTime::parse_from_rfc3339(from).ok()?;
    let b = chrono::DateTime::parse_from_rfc3339(to).ok()?;
    let mins = (b - a).num_minutes();
    Some(match mins {
        m if m < 1 => "under 1m".to_string(),
        m if m < 60 => format!("{m}m"),
        m if m < 24 * 60 => format!("{}h {}m", m / 60, m % 60),
        m => format!("{}d {}h", m / (24 * 60), m % (24 * 60) / 60),
    })
}

/// Who holds the node, what it waits on, or that a question was answered.
fn claim_line(node: &Node, tz: Tz) -> Option<String> {
    let who = node.claimed_by.as_deref().unwrap_or("an agent");
    match node.status {
        Status::InProgress => {
            let until = node.claim_expires.as_deref().unwrap_or("");
            let lapsed = until <= crate::db::now().as_str();
            Some(if lapsed {
                format!("stalled: claim by {who} expired {}", clock(until, tz))
            } else {
                format!("claimed by {who} until {}", clock(until, tz))
            })
        }
        Status::Waiting => Some(format!(
            "waiting on the user: \"{}\" (asked by {who})",
            node.waiting_on.as_deref().unwrap_or("")
        )),
        Status::Open => node.answered_at.as_deref().map(|at| {
            format!(
                "answered {}, ready to claim (the answer is in the notes)",
                clock(at, tz)
            )
        }),
        _ => None,
    }
}

/// `  Nov 14 14:02  opus-red  claimed  until ...`, newest first.
fn history(conn: &Connection, id: NodeId, tz: Tz) -> Result<Vec<String>, String> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT at, agent, type, detail FROM events WHERE node_id = ?1
             ORDER BY id DESC LIMIT ?2",
        )
        .map_err(db_err)?;
    let rows: Vec<(String, Option<String>, String, Option<String>)> = stmt
        .query_map(params![id.0, HISTORY_LINES], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .and_then(|r| r.collect())
        .map_err(db_err)?;
    Ok(rows
        .into_iter()
        .map(|(at, agent, kind, detail)| {
            let mut line = format!("  {}  {kind}", clock(&at, tz));
            if let Some(a) = agent {
                line.push_str(&format!(" by {a}"));
            }
            if let Some(d) = detail.filter(|d| !d.is_empty()) {
                let d = local_times(&d, tz);
                let short: String = d.chars().take(120).collect();
                let more = if d.chars().count() > 120 { "..." } else { "" };
                line.push_str(&format!(": {short}{more}"));
            }
            line
        })
        .collect())
}

/// Hidden by `defer_until` until a later day.
fn deferred(node: &Node, today: NaiveDate) -> bool {
    node.defer_until
        .as_deref()
        .and_then(crate::format::parse_date)
        .is_some_and(|d| d > today)
}

/// Event details store UTC timestamps (`until 2026-11-14T08:49:35Z`); show them as
/// wall-clock time in `SPOKES_TZ` like the rest of the output.
fn local_times(detail: &str, tz: Tz) -> String {
    detail
        .split(' ')
        .map(|word| {
            let end = word
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == ':' || c == '+'))
                .unwrap_or(word.len());
            let (stamp, tail) = word.split_at(end);
            if stamp.len() >= 20 && chrono::DateTime::parse_from_rfc3339(stamp).is_ok() {
                format!("{}{tail}", clock(stamp, tz))
            } else {
                word.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Descendants of `id` that are not beneath a dropped node.
const SUBTREE: &str = "WITH RECURSIVE sub(id, level) AS (
       SELECT id, 1 FROM nodes WHERE parent_id = ?1 AND user_id = ?2
       UNION ALL
       SELECT c.id, sub.level + 1 FROM sub
       JOIN nodes p ON p.id = sub.id AND p.status != 'dropped'
       JOIN nodes c ON c.parent_id = sub.id
     )";

/// The outline down to `depth` levels, by parent in sibling order, plus how many
/// live (not dropped) nodes lie deeper.
fn subtree(
    conn: &Connection,
    id: NodeId,
    depth: i64,
) -> Result<(HashMap<NodeId, Vec<Node>>, i64), String> {
    let mut stmt = conn
        .prepare_cached(&format!(
            "{SUBTREE} SELECT {NODE_COLS} FROM sub JOIN nodes n ON n.id = sub.id
             WHERE sub.level <= ?3 ORDER BY n.parent_id, n.position"
        ))
        .map_err(db_err)?;
    let rows: Vec<Node> = stmt
        .query_map(params![id.0, DEFAULT_USER, depth], node_from_row)
        .and_then(|r| r.collect())
        .map_err(db_err)?;
    let mut tree: HashMap<NodeId, Vec<Node>> = HashMap::new();
    for n in rows {
        if let Some(p) = n.parent_id {
            tree.entry(p).or_default().push(n);
        }
    }
    let deeper: i64 = conn
        .prepare_cached(&format!(
            "{SUBTREE} SELECT COUNT(*) FROM sub JOIN nodes n ON n.id = sub.id
             WHERE sub.level > ?3 AND n.status != 'dropped'"
        ))
        .and_then(|mut s| s.query_row(params![id.0, DEFAULT_USER, depth], |r| r.get(0)))
        .map_err(db_err)?;
    Ok((tree, deeper))
}

struct Outline {
    lines: Vec<String>,
    /// Nodes within the depth that did not fit under the line cap.
    capped: usize,
    dropped: usize,
    today: NaiveDate,
    /// Outline lines still to skip before printing starts (the page offset).
    skip: usize,
}

impl Outline {
    /// `parent_due` is the earliest due date above `parent`.
    fn walk(
        &mut self,
        tree: &HashMap<NodeId, Vec<Node>>,
        parent: &Node,
        level: usize,
        parent_due: Option<&str>,
    ) {
        let Some(kids) = tree.get(&parent.id) else {
            return;
        };
        let bound = earliest(parent_due, parent.due_at.as_deref());
        // In an ordered parent only the first unfinished step is actionable.
        let next_step: Option<NodeId> = (parent.ordered && !parent.status.is_closed())
            .then(|| kids.iter().find(|k| !k.status.is_closed()))
            .flatten()
            .filter(|k| k.status == Status::Open && !deferred(k, self.today))
            .map(|k| k.id);
        let indent = "  ".repeat(level);
        let mut number = 0;
        for kid in kids {
            if kid.status == Status::Dropped {
                self.dropped += 1;
                continue;
            }
            number += 1;
            if self.skip > 0 {
                self.skip -= 1;
            } else if self.lines.len() >= MAX_LINES {
                self.capped += 1;
            } else {
                let bullet = if parent.ordered {
                    format!("{number}. ")
                } else {
                    "- ".to_string()
                };
                let mut line = format!("{indent}{bullet}{}", child_line(kid, self.today, bound));
                if next_step == Some(kid.id) {
                    line.push_str("  <- next");
                }
                self.lines.push(line);
            }
            self.walk(tree, kid, level + 1, bound);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{IdArg, Kind, NumArg};
    use crate::store::add;
    use crate::store::add::tests::args;
    use crate::store::test_support::temp_db;

    /// The output without the dated "Created ..." line, so exact comparisons stay stable.
    fn no_life(out: String) -> String {
        out.lines()
            .filter(|l| !l.starts_with("Created "))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn get_args(id: Option<i64>, depth: Option<i64>) -> GetArgs {
        GetArgs {
            id: id.map(IdArg::Number),
            depth: depth.map(NumArg::Number),
            notes: None,
            history: None,
            full_paths: None,
            offset: None,
            document: None,
            document_version: None,
        }
    }

    #[test]
    fn long_ancestor_titles_are_cut_with_ids_unless_full_paths() {
        let (mut conn, dir) = temp_db("get-long-path");
        let long_a = "Alpha ancestor with a very long descriptive title indeed";
        let long_b = "Supercalifragilisticexpialidocious_and_more_without_spaces";
        add(&mut conn, args(None, long_a, Kind::Area)).unwrap(); // 2
        add(&mut conn, args(Some(2), long_b, Kind::Task)).unwrap(); // 3
        add(&mut conn, args(Some(3), "Short", Kind::Task)).unwrap(); // 4
        let own = "Own title that is also well over forty characters long";
        add(&mut conn, args(Some(4), own, Kind::Task)).unwrap(); // 5
        let out = get(&conn, get_args(Some(5), None), chrono_tz::UTC).unwrap();
        let path = out.lines().nth(1).unwrap();
        assert_eq!(
            path,
            "Alpha ancestor with a very long… (SPOKE-2) / Supercalifragilisticexpialidocious_and_m… (SPOKE-3) / Short (SPOKE-4)"
        );
        assert!(out.lines().next().unwrap().contains(own));
        let mut a = get_args(Some(5), None);
        a.full_paths = Some(true);
        let out = get(&conn, a, chrono_tz::UTC).unwrap();
        assert_eq!(
            out.lines().nth(1).unwrap(),
            format!("{long_a} (SPOKE-2) / {long_b} (SPOKE-3) / Short (SPOKE-4)")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn deep_path_shows_last_three_ancestors_with_ids_unless_full_paths() {
        let (mut conn, dir) = temp_db("get-deep-path");
        add(&mut conn, args(None, "Personal", Kind::Area)).unwrap(); // 2
        add(&mut conn, args(Some(2), "Development", Kind::Area)).unwrap(); // 3
        add(&mut conn, args(Some(3), "Projects", Kind::Area)).unwrap(); // 4
        add(&mut conn, args(Some(4), "Spokes", Kind::Task)).unwrap(); // 5
        add(&mut conn, args(Some(5), "Leaf", Kind::Task)).unwrap(); // 6
        let path_line = |full: Option<bool>| {
            let mut a = get_args(Some(6), None);
            a.full_paths = full;
            get(&conn, a, chrono_tz::UTC)
                .unwrap()
                .lines()
                .nth(1)
                .unwrap()
                .to_string()
        };
        assert_eq!(
            path_line(None),
            "… / Development (SPOKE-3) / Projects (SPOKE-4) / Spokes (SPOKE-5)"
        );
        assert_eq!(
            path_line(Some(true)),
            "Personal (SPOKE-2) / Development (SPOKE-3) / Projects (SPOKE-4) / Spokes (SPOKE-5)"
        );
        // Three ancestors or fewer: nothing is cut, no leading "… / ".
        let mut a = get_args(Some(5), None);
        a.full_paths = None;
        let out = get(&conn, a, chrono_tz::UTC).unwrap();
        assert_eq!(
            out.lines().nth(1).unwrap(),
            "Personal (SPOKE-2) / Development (SPOKE-3) / Projects (SPOKE-4)"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn shows_root_and_children() {
        let (mut conn, dir) = temp_db("get");
        for t in ["Home", "Work", "Hobbies"] {
            add(&mut conn, args(None, t, Kind::Area)).unwrap();
        }
        let out = no_life(get(&conn, get_args(None, None), chrono_tz::UTC).unwrap());
        assert_eq!(
            out,
            "SPOKE-1 area  To do\n  - SPOKE-2 area  Home\n  - SPOKE-3 area  Work\n  - SPOKE-4 area  Hobbies"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn ordered_parent_marks_next_step_and_breadcrumb() {
        let (mut conn, dir) = temp_db("get-ordered");
        add(&mut conn, args(None, "Hobbies", Kind::Area)).unwrap();
        let mut p = args(Some(2), "Deploy", Kind::Task);
        p.node.ordered = Some(true);
        p.node.notes = Some("plan".into());
        add(&mut conn, p).unwrap();
        add(&mut conn, args(Some(3), "Step one", Kind::Task)).unwrap();
        add(&mut conn, args(Some(3), "Step two", Kind::Task)).unwrap();
        let out = no_life(
            get(
                &conn,
                GetArgs {
                    id: Some(IdArg::Text("SPOKE-3".into())),
                    depth: None,
                    notes: Some(true),
                    history: None,
                    full_paths: None,
                    offset: None,
                    document: None,
                    document_version: None,
                },
                chrono_tz::UTC,
            )
            .unwrap(),
        );
        assert_eq!(
            out,
            "SPOKE-3 task ordered (0/2) +notes  Deploy\nHobbies (SPOKE-2)\n  1. SPOKE-4 open  Step one  <- next\n  2. SPOKE-5 open  Step two\nNOTES\nplan"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_node_is_an_actionable_error() {
        let (conn, dir) = temp_db("get-missing");
        let err = get(&conn, get_args(Some(42), None), chrono_tz::UTC).unwrap_err();
        assert!(err.starts_with("SPOKE-42 does not exist"), "{err}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn life_line_shows_creator_claims_and_elapsed_time() {
        let (mut conn, dir) = temp_db("get-life");
        let mut a = args(None, "Fresh", Kind::Task);
        a.agent = Some("opus-x".into());
        add(&mut conn, a).unwrap(); // 2
        add(&mut conn, args(None, "Worked", Kind::Task)).unwrap(); // 3
        let life = |conn: &Connection, id| {
            get(conn, get_args(Some(id), None), chrono_tz::UTC)
                .unwrap()
                .lines()
                .find(|l| l.starts_with("Created "))
                .unwrap()
                .to_string()
        };
        // Never claimed: only the created part, with its agent.
        let today = crate::db::now()[..10].to_string();
        assert_eq!(life(&conn, 2), format!("Created {today} by opus-x."));
        // Unknown agent: just the date.
        conn.execute("UPDATE events SET type = 'imported' WHERE node_id = 3", [])
            .unwrap();
        assert_eq!(life(&conn, 3), format!("Created {today}."));

        // Two claims and a finish, with times set by hand.
        conn.execute(
            "UPDATE nodes SET created_at = '2026-11-23T08:00:00Z', status = 'done',
                    completed_at = '2026-12-02T09:10:00Z' WHERE id = 3",
            [],
        )
        .unwrap();
        for (at, agent, kind, detail) in [
            ("2026-11-23T08:00:00Z", "opus-x", "created", "Worked"),
            (
                "2026-12-01T14:02:00Z",
                "sonnet-a",
                "claimed",
                "until 2026-12-01T18:02:00Z",
            ),
            (
                "2026-12-01T15:00:00Z",
                "sonnet-a",
                "claimed",
                "renewed until 2026-12-01T19:00:00Z",
            ),
            (
                "2026-12-01T20:00:00Z",
                "sonnet-b",
                "claimed",
                "took over from sonnet-a; until x",
            ),
            (
                "2026-12-02T09:10:00Z",
                "sonnet-b",
                "status",
                "in_progress -> done",
            ),
        ] {
            conn.execute(
                "INSERT INTO events (node_id, at, agent, type, detail) VALUES (3, ?1, ?2, ?3, ?4)",
                params![at, agent, kind, detail],
            )
            .unwrap();
        }
        assert_eq!(
            life(&conn, 3),
            "Created 2026-11-23 by opus-x. Claimed 2026-12-01 20:00 by sonnet-b (2 claims). Done 2026-12-02 09:10 by sonnet-b, 19h 8m after first claim."
        );
        // Dropped.
        conn.execute("UPDATE nodes SET status = 'dropped' WHERE id = 3", [])
            .unwrap();
        conn.execute(
            "INSERT INTO events (node_id, at, agent, type, detail) VALUES (3, '2026-12-03T10:00:00Z', 'opus-x', 'status', 'in_progress -> dropped')",
            [],
        )
        .unwrap();
        assert!(
            life(&conn, 3).ends_with("Dropped 2026-12-03 by opus-x."),
            "{}",
            life(&conn, 3)
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn offset_pages_the_outline_without_gaps_and_keeps_step_numbers() {
        let (mut conn, dir) = temp_db("get-page");
        let mut p = args(None, "Big", Kind::Task);
        p.node.ordered = Some(true);
        add(&mut conn, p).unwrap(); // 2
        for i in 1..=70 {
            add(&mut conn, args(Some(2), &format!("Step {i}"), Kind::Task)).unwrap();
        }
        let page = |offset: Option<i64>| {
            let mut a = get_args(Some(2), None);
            a.notes = Some(true);
            a.offset = offset.map(NumArg::Number);
            get(&conn, a, chrono_tz::UTC).unwrap()
        };
        let one = page(None);
        assert!(
            one.contains(
                "(+10 more not shown. Pass offset: 60 for the next page, or get a child.)"
            ),
            "{one}"
        );
        assert!(one.contains("NOTES") || one.contains("(no notes)"));
        let two = page(Some(60));
        assert!(!two.contains("more not shown"), "{two}");
        assert!(two.contains("  61. SPOKE-63 open  Step 61"), "{two}");
        assert!(two.contains("  70. SPOKE-72 open  Step 70"), "{two}");
        assert!(!two.contains("open  Step 60"), "{two}");
        assert!(!two.contains("(no notes)"), "{two}");
        assert!(two.starts_with(one.lines().next().unwrap()));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn outline_is_capped_and_counts_what_it_left_out() {
        let (mut conn, dir) = temp_db("get-cap");
        add(&mut conn, args(None, "Big", Kind::Area)).unwrap(); // 2
        for i in 0..70 {
            add(&mut conn, args(Some(2), &format!("Item {i}"), Kind::Task)).unwrap();
        }
        // Children of the first item sit below depth 1; one dropped item is hidden.
        add(&mut conn, args(Some(3), "Deep", Kind::Task)).unwrap();
        crate::store::set_status(
            &mut conn,
            serde_json::from_value(serde_json::json!({"ids": ["SPOKE-4"], "status": "dropped"}))
                .unwrap(),
            crate::format::today_in(chrono_tz::UTC),
        )
        .unwrap();
        let out = no_life(get(&conn, get_args(Some(2), None), chrono_tz::UTC).unwrap());
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 2 + 60 + 3, "{out}");
        assert_eq!(
            &lines[62..],
            [
                "(+9 more not shown. Pass offset: 60 for the next page, or get a child.)",
                "(+1 more below depth 1. Pass a larger depth, or get a child.)",
                "(1 dropped not shown)"
            ]
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
