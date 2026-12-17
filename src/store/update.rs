//! `update`: change a node's fields, replace its notes or append to them.

use chrono_tz::Tz;
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};

use super::add::{
    AREA_RECUR, MAX_NOTES, clean_aliases, clean_date, clean_notes, clean_priority,
    clean_recur_change, clean_source, clean_title, clean_updated, recur_step_error,
};
use super::{
    ToolResult, ancestors, children, clean_agent, db_err, links, log_event_before, refuse_stage,
    renew_leases, require, touch,
};
use crate::db::now;
use crate::model::{Kind, Node, Refinement, Status, WorkType, priority_label};
use crate::recur::Rule;
use crate::tools::args::UpdateArgs;

/// The notes body, `None` when there is none or it was cleared (an empty body is no notes).
fn notes_body(conn: &Connection, id: crate::model::NodeId) -> Result<Option<String>, String> {
    Ok(conn
        .query_row(
            "SELECT body FROM notes WHERE node_id = ?1",
            params![id.0],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(db_err)?
        .filter(|b| !b.is_empty()))
}

/// The previous value of every field this update replaced or cleared, keyed by field name
/// (`None` when nothing was overwritten). Kept in `events.before`, so nothing is lost.
fn before_values(
    old: &Node,
    new: &Node,
    aliases: (&Option<String>, &Option<String>),
    notes: (&Option<String>, &Option<String>, bool),
) -> Option<serde_json::Value> {
    use serde_json::{Value, json};
    let mut m = serde_json::Map::new();
    let mut put = |key: &str, changed: bool, old: Value| {
        if changed {
            m.insert(key.to_string(), old);
        }
    };
    put("title", old.title != new.title, json!(old.title));
    put("kind", old.kind != new.kind, json!(old.kind.as_str()));
    put("ordered", old.ordered != new.ordered, json!(old.ordered));
    put(
        "priority",
        old.priority != new.priority,
        json!(old.priority),
    );
    put("due", old.due_at != new.due_at, json!(old.due_at));
    put(
        "defer_until",
        old.defer_until != new.defer_until,
        json!(old.defer_until),
    );
    put("aliases", aliases.0 != aliases.1, json!(aliases.0));
    put("recur", old.recur != new.recur, json!(old.recur));
    put(
        "type",
        old.work_type != new.work_type,
        json!(old.work_type.map(|t| t.as_str())),
    );
    put(
        "refinement",
        old.refinement != new.refinement,
        json!(old.refinement.map(|r| r.as_str())),
    );
    put(
        "tracked",
        old.tracked_at != new.tracked_at,
        json!(old.tracked_at),
    );
    put("notes", notes.2 && notes.0 != notes.1, json!(notes.0));
    (!m.is_empty()).then_some(Value::Object(m))
}

/// The header `notes_append` puts above each paragraph: `-- 2026-12-09 14:05 opus-red --`
/// (the server's time zone; no agent label, no label).
pub(crate) fn stamp_header(
    at: chrono::DateTime<chrono::Utc>,
    tz: Tz,
    agent: Option<&str>,
) -> String {
    let when = at.with_timezone(&tz).format("%Y-%m-%d %H:%M");
    match agent {
        Some(a) => format!("-- {when} {a} --"),
        None => format!("-- {when} --"),
    }
}

pub fn update(conn: &mut Connection, args: UpdateArgs, tz: Tz) -> ToolResult {
    let id = args.id.parse()?;
    let agent = clean_agent(args.agent.as_deref())?;
    if args.notes.is_some() && args.notes_append.is_some() {
        return Err(
            "pass notes (replace the body) or notes_append (add to it), not both.".to_string(),
        );
    }

    refuse_stage(args.stage.as_ref())?;
    if args.children.is_some() {
        return Err(format!(
            "update does not take children, so nothing was changed. To add them under {id}, call add with parent: \"{id}\" and children (leave title out); they go in one call, in order."
        ));
    }
    if args.source.is_some() {
        return Err(
            "source can't be replaced or cleared: it is the user's original words. Use source_append to add a later message."
                .to_string(),
        );
    }
    let source_append = clean_source(args.source_append.as_deref())?;
    if args.source_append.is_some() && source_append.is_none() {
        return Err("source_append is empty. Pass the user's words to add.".to_string());
    }
    let link_spec = links::Spec {
        blocked_by: links::parse_ids("blocked_by", args.blocked_by.as_deref())?,
        blocks: links::parse_ids("blocks", args.blocks.as_deref())?,
        related: links::parse_ids("related", args.related.as_deref())?,
        unlink: links::parse_ids("unlink", args.unlink.as_deref())?,
    };

    // Column assignments, validated before anything is written.
    let mut sets: Vec<(&str, Value)> = Vec::new();
    let mut changed: Vec<&str> = Vec::new();
    if let Some(t) = &args.title {
        sets.push(("title", Value::Text(clean_title(t)?)));
        changed.push("title");
    }
    if let Some(k) = args.kind {
        sets.push(("kind", Value::Text(k.as_str().to_string())));
        changed.push("kind");
    }
    if let Some(o) = args.ordered {
        sets.push(("ordered", Value::Integer(o.into())));
        changed.push("ordered");
    }
    if let Some(p) = clean_priority(args.priority.as_ref(), true)? {
        sets.push((
            "priority",
            if p == 0 {
                Value::Null
            } else {
                Value::Integer(p)
            },
        ));
        changed.push("priority");
    }
    for (field, column, raw) in [
        ("due", "due_at", &args.due),
        ("defer_until", "defer_until", &args.defer_until),
    ] {
        if let Some(raw) = raw {
            let value = if raw.trim().is_empty() {
                Value::Null
            } else {
                Value::Text(clean_date(field, raw)?)
            };
            sets.push((column, value));
            changed.push(field);
        }
    }
    if let Some(a) = &args.aliases {
        sets.push((
            "aliases",
            clean_aliases(a)?.map_or(Value::Null, Value::Text),
        ));
        changed.push("aliases");
    }
    let recur = clean_recur_change(args.recur.as_ref())?;
    if let Some(r) = &recur {
        sets.push(("recur", r.clone().map_or(Value::Null, Value::Text)));
        changed.push(if r.is_some() {
            "recur"
        } else {
            "recur cleared"
        });
    }
    if let Some(t) = clean_updated(args.work_type.as_deref(), WorkType::parse_loose)? {
        sets.push((
            "work_type",
            t.map_or(Value::Null, |t| Value::Text(t.as_str().to_string())),
        ));
        changed.push(if t.is_some() { "type" } else { "type cleared" });
    }
    if let Some(s) = clean_updated(args.refinement.as_deref(), Refinement::parse_loose)? {
        sets.push((
            "refinement",
            s.map_or(Value::Null, |s| Value::Text(s.as_str().to_string())),
        ));
        changed.push(if s.is_some() {
            "refinement"
        } else {
            "refinement cleared"
        });
    }
    if let Some(t) = args.tracked {
        changed.push(if t { "tracked" } else { "untracked" });
    }
    let replace_notes = args
        .notes
        .as_deref()
        .map(|n| clean_notes(Some(n)))
        .transpose()?;
    let append = clean_notes(args.notes_append.as_deref())?;
    if args.notes_append.is_some() && append.is_none() {
        return Err("notes_append is empty. Pass the text to add.".to_string());
    }
    let document = args
        .document
        .as_ref()
        .map(super::documents::clean)
        .transpose()?;
    if sets.is_empty()
        && args.tracked.is_none()
        && replace_notes.is_none()
        && append.is_none()
        && source_append.is_none()
        && link_spec.is_empty()
        && document.is_none()
    {
        return Err(
            "nothing to update. Pass at least one field (title, kind, type, refinement, tracked, ordered, priority, due, defer_until, aliases, recur, notes, notes_append, source_append, blocked_by, blocks, related, unlink, document). To change status use set_status; to reparent use move."
                .to_string(),
        );
    }

    let tx = conn.transaction().map_err(db_err)?;
    let node = require(&tx, id)?;
    if let Some(kind) = args.kind
        && kind != node.kind
    {
        check_kind_change(&tx, &node, kind)?;
    }
    check_recur(&tx, &node, args.kind, args.ordered, recur.as_ref())?;
    if let Some(t) = &args.title
        && !node.status.is_closed()
        && let Some(parent_id) = node.parent_id
    {
        let title = clean_title(t)?;
        if let Some(existing) = super::dupes::sibling_clash(&tx, parent_id, &title, Some(id))? {
            let parent = require(&tx, parent_id)?;
            return Err(super::dupes::refusal(&existing, &parent, &title));
        }
    }

    // The stored refinement, which a closed node keeps but does not show.
    let (old_aliases, old_refinement): (Option<String>, Option<String>) = tx
        .query_row(
            "SELECT aliases, refinement FROM nodes WHERE id = ?1",
            params![id.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(db_err)?;
    let old_notes_len = tx
        .query_row(
            "SELECT length(body) FROM notes WHERE node_id = ?1",
            params![id.0],
            |r| r.get::<_, i64>(0),
        )
        .optional()
        .map_err(db_err)?
        .unwrap_or(0);
    let old_body = notes_body(&tx, id)?;
    let append_len = append.as_ref().map(|t| t.chars().count());
    let source_len = source_append.as_ref().map(|t| t.chars().count());
    let new_notes_len = replace_notes
        .as_ref()
        .map(|n| n.as_ref().map_or(0, |b| b.chars().count()));

    let now = now();
    let link_parts = links::apply(&tx, id, &link_spec, agent.as_deref(), &now)?;
    if !sets.is_empty() {
        let assignments: Vec<String> = sets
            .iter()
            .enumerate()
            .map(|(i, (col, _))| format!("{col} = ?{}", i + 1))
            .collect();
        let mut values: Vec<Value> = sets.into_iter().map(|(_, v)| v).collect();
        values.push(Value::Integer(id.0));
        let n = values.len();
        // Column names come from the fixed list above, never from input.
        tx.execute(
            &format!(
                "UPDATE nodes SET {} WHERE id = ?{n}",
                assignments.join(", ")
            ),
            params_from_iter(values),
        )
        .map_err(db_err)?;
    }

    match args.tracked {
        // Tracking twice keeps the first time.
        Some(true) => tx.execute(
            "UPDATE nodes SET tracked_at = ?1 WHERE id = ?2 AND tracked_at IS NULL",
            params![now, id.0],
        ),
        Some(false) => tx.execute(
            "UPDATE nodes SET tracked_at = NULL WHERE id = ?1",
            params![id.0],
        ),
        None => Ok(0),
    }
    .map_err(db_err)?;

    match (replace_notes, append) {
        (Some(None), _) => {
            // Clearing keeps the row with an empty body (invariants.md rule 1: nothing is deleted).
            tx.execute(
                "UPDATE notes SET body = '' WHERE node_id = ?1",
                params![id.0],
            )
            .map_err(db_err)?;
            changed.push("notes cleared");
        }
        (Some(Some(body)), _) => {
            tx.execute(
                "INSERT INTO notes (node_id, body) VALUES (?1, ?2)
                 ON CONFLICT(node_id) DO UPDATE SET body = excluded.body",
                params![id.0, body],
            )
            .map_err(db_err)?;
            changed.push("notes replaced");
        }
        (None, Some(text)) => {
            let text = format!(
                "{}\n{text}",
                stamp_header(chrono::Utc::now(), tz, agent.as_deref())
            );
            let body = match &old_body {
                Some(old) => format!("{old}\n\n{text}"),
                None => text,
            };
            if body.len() > MAX_NOTES {
                return Err(format!(
                    "notes would grow past {MAX_NOTES} bytes. Replace them with a shorter summary using notes."
                ));
            }
            tx.execute(
                "INSERT INTO notes (node_id, body) VALUES (?1, ?2)
                 ON CONFLICT(node_id) DO UPDATE SET body = excluded.body",
                params![id.0, body],
            )
            .map_err(db_err)?;
            changed.push("notes appended");
        }
        (None, None) => {}
    }
    if let Some(text) = source_append {
        let old: Option<String> = tx
            .query_row(
                "SELECT source FROM nodes WHERE id = ?1",
                params![id.0],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        let body = match old {
            Some(old) => format!("{old}\n\n{text}"),
            None => text,
        };
        if body.len() > MAX_NOTES {
            return Err(format!(
                "source would grow past {MAX_NOTES} bytes. It can't be shortened; add the rest to notes."
            ));
        }
        tx.execute(
            "UPDATE nodes SET source = ?1 WHERE id = ?2",
            params![body, id.0],
        )
        .map_err(db_err)?;
        changed.push("source appended");
    }
    let attached = match &document {
        Some(doc) => {
            let title = args.title.as_deref().map_or(node.title.clone(), |t| {
                clean_title(t).unwrap_or_else(|_| node.title.clone())
            });
            let version = super::documents::attach(&tx, id, doc, &title, agent.as_deref(), &now)
                .map_err(db_err)?;
            let size = super::documents::size(doc.html.len() as i64);
            Some(format!(
                "{} v{version} attached ({size}{})",
                doc.kind.as_str(),
                match version {
                    1 => String::new(),
                    2 => "; v1 kept".to_string(),
                    v => format!("; v1 to v{} kept", v - 1),
                }
            ))
        }
        None => None,
    };
    tx.execute(
        "UPDATE nodes SET updated_at = ?1 WHERE id = ?2",
        params![now, id.0],
    )
    .map_err(db_err)?;
    super::fts::reindex(&tx, id).map_err(db_err)?;
    let after = require(&tx, id)?;
    // The stored refinement, which a closed node keeps but does not show.
    let (new_aliases, new_refinement): (Option<String>, Option<String>) = tx
        .query_row(
            "SELECT aliases, refinement FROM nodes WHERE id = ?1",
            params![id.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(db_err)?;
    let before = before_values(
        &node,
        &after,
        (&old_aliases, &new_aliases),
        (&old_body, &notes_body(&tx, id)?, args.notes.is_some()),
    );
    // A call that only linked or unlinked is already in the log as `linked` / `unlinked`.
    if !changed.is_empty() {
        let detail = changed.join(", ");
        log_event_before(
            &tx,
            id,
            &now,
            agent.as_deref(),
            "updated",
            &detail,
            before.as_ref(),
        )
        .map_err(db_err)?;
    }
    touch(&tx, id, &now).map_err(db_err)?;
    renew_leases(&tx, id, agent.as_deref(), &now).map_err(db_err)?;
    let diff = Diff {
        old: &node,
        new: &after,
        args: &args,
        inherited: inherited_priority(&tx, id)?,
        aliases: (old_aliases, new_aliases),
        refinement: (old_refinement, new_refinement),
        notes: (old_notes_len, new_notes_len, append_len),
        source_len,
        links: &link_parts,
        document: attached,
    };
    let mut reply = format!("Updated {id} {}: {}", after.title, diff.describe());
    if document.as_ref().is_some_and(|d| d.loads_remote) {
        reply.push_str("\nWarning: the page loads something from the network (a script, stylesheet, font or image by URL). Spokes View blocks every network request, so that part will be missing. Inline it instead.");
    }
    if matches!(&args.refinement, Some(r) if !r.trim().is_empty())
        && let Some(line) = crate::hints::hint(&crate::hints::Action::Refined { node: &after })
    {
        reply.push('\n');
        reply.push_str(&line);
    }
    if args.notes_append.is_some() {
        let held_above = agent.as_deref().is_some_and(|a| {
            ancestors(&tx, id).is_ok_and(|up| {
                up.iter().any(|n| {
                    n.status == Status::InProgress
                        && n.claimed_by.as_deref() == Some(a)
                        && n.claim_expires.as_deref() > Some(now.as_str())
                })
            })
        });
        let action = crate::hints::Action::NotesAppended {
            node: &after,
            held_above,
        };
        if let Some(line) = crate::hints::hint(&action) {
            reply.push('\n');
            reply.push_str(&line);
        }
    }
    tx.commit().map_err(db_err)?;
    Ok(reply)
}

/// The nearest ancestor that sets a priority: where an unset one is inherited from.
fn inherited_priority(conn: &Connection, id: crate::model::NodeId) -> Result<Option<Node>, String> {
    Ok(ancestors(conn, id)?
        .into_iter()
        .rev()
        .find(|a| a.priority.is_some()))
}

/// Cuts a title for a reply: about 60 characters, then `…`.
fn cut_title(title: &str) -> String {
    match title.char_indices().nth(TITLE_CUT) {
        Some((at, _)) => format!("{}…", title[..at].trim_end()),
        None => title.to_string(),
    }
}

const TITLE_CUT: usize = 60;

/// What an update changed, as `old -> new` per field, for the reply.
struct Diff<'a> {
    old: &'a Node,
    new: &'a Node,
    args: &'a UpdateArgs,
    inherited: Option<Node>,
    aliases: (Option<String>, Option<String>),
    refinement: (Option<String>, Option<String>),
    /// Old length, new length when replaced or cleared, and the length appended.
    notes: (i64, Option<usize>, Option<usize>),
    source_len: Option<usize>,
    /// What the link arguments did, one phrase each.
    links: &'a [String],
    /// The document attached, as a phrase.
    document: Option<String>,
}

impl Diff<'_> {
    fn describe(&self) -> String {
        let (old, new, args) = (self.old, self.new, self.args);
        let mut parts: Vec<String> = Vec::new();
        let none = |v: Option<String>| v.unwrap_or_else(|| "none".to_string());
        let mut field = |name: &str, before: String, after: String| {
            parts.push(if before == after {
                format!("{name} {after} (unchanged)")
            } else {
                format!("{name} {before} -> {after}")
            });
        };
        if args.title.is_some() {
            field(
                "title",
                format!("\"{}\"", cut_title(&old.title)),
                format!("\"{}\"", cut_title(&new.title)),
            );
        }
        if args.kind.is_some() {
            field(
                "kind",
                old.kind.as_str().to_string(),
                new.kind.as_str().to_string(),
            );
        }
        if args.ordered.is_some() {
            field("ordered", old.ordered.to_string(), new.ordered.to_string());
        }
        if args.priority.is_some() {
            let label = |n: &Node| n.priority.map(priority_label);
            let after = match (new.priority, &self.inherited) {
                (Some(p), _) => priority_label(p),
                (None, Some(from)) => format!(
                    "inherits {} from {}",
                    priority_label(from.priority.unwrap_or(0)),
                    from.id
                ),
                (None, None) => "none".to_string(),
            };
            field("priority", none(label(old)), after);
        }
        if args.due.is_some() {
            field("due", none(old.due_at.clone()), none(new.due_at.clone()));
        }
        if args.defer_until.is_some() {
            field(
                "defer_until",
                none(old.defer_until.clone()),
                none(new.defer_until.clone()),
            );
        }
        if args.aliases.is_some() {
            let list = |a: &Option<String>| {
                format!(
                    "[{}]",
                    a.as_deref()
                        .map_or(String::new(), |a| a.replace('\n', ", "))
                )
            };
            field("aliases", list(&self.aliases.0), list(&self.aliases.1));
        }
        if args.recur.is_some() {
            let rule = |r: &Option<String>| {
                none(
                    r.as_deref()
                        .map(|r| Rule::from_json(r).map_or_else(|| r.to_string(), Rule::describe)),
                )
            };
            field("recur", rule(&old.recur), rule(&new.recur));
        }
        if args.work_type.is_some() {
            let name = |t: Option<WorkType>| none(t.map(|t| t.as_str().to_string()));
            field("type", name(old.work_type), name(new.work_type));
        }
        if args.refinement.is_some() {
            field(
                "refinement",
                none(self.refinement.0.clone()),
                none(self.refinement.1.clone()),
            );
        }
        if args.tracked.is_some() {
            field(
                "tracked",
                old.tracked_at.is_some().to_string(),
                new.tracked_at.is_some().to_string(),
            );
        }
        let (old_len, new_len, appended) = self.notes;
        match (new_len, appended) {
            (Some(0), _) => parts.push(format!("notes cleared ({old_len} chars)")),
            (Some(n), _) => parts.push(format!("notes replaced ({old_len} -> {n} chars)")),
            (None, Some(n)) => parts.push(format!("notes +{n} chars")),
            (None, None) => {}
        }
        if let Some(n) = self.source_len {
            parts.push(format!("source +{n} chars"));
        }
        parts.extend(self.links.iter().cloned());
        if let Some(d) = &self.document {
            parts.push(d.clone());
        }
        parts.join("; ")
    }
}

/// Only tasks repeat, and never as a step of an ordered parent (see `recur_step_error`).
fn check_recur(
    conn: &Connection,
    node: &crate::model::Node,
    kind: Option<Kind>,
    ordered: Option<bool>,
    recur: Option<&Option<String>>,
) -> Result<(), String> {
    let repeats = match recur {
        Some(r) => r.is_some(),
        None => node.recur.is_some(),
    };
    if repeats && kind.unwrap_or(node.kind) == Kind::Area {
        return Err(format!("{} {}: {AREA_RECUR}", node.id, node.title));
    }
    if matches!(recur, Some(Some(_)))
        && let Some(pid) = node.parent_id
    {
        let parent = require(conn, pid)?;
        if parent.ordered {
            return Err(recur_step_error(&parent.id.to_string(), &parent.title));
        }
    }
    if ordered == Some(true)
        && !node.ordered
        && let Some(kid) = children(conn, node.id)?
            .into_iter()
            .find(|c| c.recur.is_some() && !c.status.is_closed())
    {
        return Err(format!(
            "{} {} repeats, and steps of an ordered parent cannot repeat on their own. Stop it repeating (update recur \"\") or leave {} unordered.",
            kid.id, kid.title, node.id
        ));
    }
    Ok(())
}

/// Areas live only under areas, and areas never finish.
fn check_kind_change(
    conn: &Connection,
    node: &crate::model::Node,
    kind: Kind,
) -> Result<(), String> {
    match kind {
        Kind::Area => {
            if node.status == Status::Done {
                return Err(format!(
                    "{} is done; areas never finish. Reopen it with set_status first.",
                    node.id
                ));
            }
            if let Some(pid) = node.parent_id {
                let parent = require(conn, pid)?;
                if parent.kind == Kind::Task {
                    return Err(format!(
                        "{} sits under the task {} {}; areas can only go under areas. Move it under an area first.",
                        node.id, parent.id, parent.title
                    ));
                }
            }
        }
        Kind::Task => {
            if node.parent_id.is_none() {
                return Err(format!("{} is the root and stays an area.", node.id));
            }
            if let Some(area) = children(conn, node.id)?
                .into_iter()
                .find(|c| c.kind == Kind::Area)
            {
                return Err(format!(
                    "{} holds the area {} {}; areas can only go under areas. Move that area out, or make it a task, first.",
                    node.id, area.id, area.title
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{IdArg, SettableStatus};
    use crate::store::add::tests::args;
    use crate::store::test_support::temp_db;
    use crate::store::{add, get, set_status};
    use crate::tools::args::{GetArgs, SetStatusArgs};
    use serde_json::json;

    fn up(conn: &mut Connection, v: serde_json::Value) -> ToolResult {
        update(conn, serde_json::from_value(v).unwrap(), chrono_tz::UTC)
    }

    fn get_text(conn: &Connection, id: i64, notes: bool) -> String {
        let a: GetArgs = serde_json::from_value(json!({"id": id, "notes": notes})).unwrap();
        get(conn, a, chrono_tz::UTC).unwrap()
    }

    type Row = (
        String,
        bool,
        Option<i64>,
        Option<String>,
        Option<String>,
        Option<String>,
    );

    fn row(conn: &Connection, id: i64) -> Row {
        conn.query_row(
            "SELECT title, ordered, priority, due_at, defer_until, aliases FROM nodes WHERE id = ?1",
            params![id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .unwrap()
    }

    fn notes_row(conn: &Connection, id: i64) -> Option<String> {
        conn.query_row(
            "SELECT body FROM notes WHERE node_id = ?1",
            params![id],
            |r| r.get(0),
        )
        .optional()
        .unwrap()
    }

    fn close(conn: &mut Connection, id: &str, status: SettableStatus) {
        set_status(
            conn,
            SetStatusArgs {
                id: None,
                ids: Some(vec![IdArg::Text(id.to_string())]),
                status,
                agent: None,
            },
            crate::format::today_in(chrono_tz::UTC),
        )
        .unwrap();
    }

    #[test]
    fn updates_and_clears_plain_fields() {
        let (mut conn, dir) = temp_db("up-fields");
        add(&mut conn, args(None, "Task", Kind::Task)).unwrap(); // 2

        let out = up(
            &mut conn,
            json!({"id": "SPOKE-2", "title": "  New title  "}),
        )
        .unwrap();
        assert_eq!(
            out,
            "Updated SPOKE-2 New title: title \"Task\" -> \"New title\""
        );
        assert_eq!(row(&conn, 2).0, "New title");

        let out = up(&mut conn, json!({"id": 2, "ordered": true})).unwrap();
        assert_eq!(out, "Updated SPOKE-2 New title: ordered false -> true");
        assert!(row(&conn, 2).1);
        up(&mut conn, json!({"id": 2, "ordered": false})).unwrap();
        assert!(!row(&conn, 2).1);

        up(&mut conn, json!({"id": 2, "priority": 2})).unwrap();
        assert_eq!(row(&conn, 2).2, Some(2));
        up(&mut conn, json!({"id": 2, "priority": "3"})).unwrap();
        assert_eq!(row(&conn, 2).2, Some(3));
        up(&mut conn, json!({"id": 2, "priority": 0})).unwrap();
        assert_eq!(row(&conn, 2).2, None);

        up(&mut conn, json!({"id": 2, "due": "2026-12-31"})).unwrap();
        assert_eq!(row(&conn, 2).3.as_deref(), Some("2026-12-31"));
        up(&mut conn, json!({"id": 2, "due": ""})).unwrap();
        assert_eq!(row(&conn, 2).3, None);

        let out = up(&mut conn, json!({"id": 2, "defer_until": "2027-01-05"})).unwrap();
        assert_eq!(
            out,
            "Updated SPOKE-2 New title: defer_until none -> 2027-01-05"
        );
        assert_eq!(row(&conn, 2).4.as_deref(), Some("2027-01-05"));
        up(&mut conn, json!({"id": 2, "defer_until": ""})).unwrap();
        assert_eq!(row(&conn, 2).4, None);

        up(
            &mut conn,
            json!({"id": 2, "aliases": ["one", "two  words"]}),
        )
        .unwrap();
        assert_eq!(row(&conn, 2).5.as_deref(), Some("one\ntwo words"));
        up(&mut conn, json!({"id": 2, "aliases": ["only"]})).unwrap();
        assert_eq!(row(&conn, 2).5.as_deref(), Some("only"));
        up(&mut conn, json!({"id": 2, "aliases": []})).unwrap();
        assert_eq!(row(&conn, 2).5, None);

        // Several fields at once, other fields untouched.
        let out = up(
            &mut conn,
            json!({"id": 2, "title": "Multi", "priority": 1, "due": "2026-11-20"}),
        )
        .unwrap();
        assert_eq!(
            out,
            "Updated SPOKE-2 Multi: title \"New title\" -> \"Multi\"; priority none -> 1 urgent; due none -> 2026-11-20"
        );
        let r = row(&conn, 2);
        assert_eq!(
            (r.0.as_str(), r.2, r.3.as_deref()),
            ("Multi", Some(1), Some("2026-11-20"))
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn refinement_on_a_closed_node_echoes_the_stored_value() {
        let (mut conn, dir) = temp_db("up-closed-ref");
        add(&mut conn, args(None, "Task", Kind::Task)).unwrap(); // 2
        conn.execute("UPDATE nodes SET status = 'done' WHERE id = 2", [])
            .unwrap();
        let out = up(&mut conn, json!({"id": 2, "refinement": "idea"})).unwrap();
        assert_eq!(out, "Updated SPOKE-2 Task: refinement none -> idea");
        let out = up(&mut conn, json!({"id": 2, "refinement": "idea"})).unwrap();
        assert_eq!(out, "Updated SPOKE-2 Task: refinement idea (unchanged)");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn sets_changes_and_clears_type_and_refinement() {
        let (mut conn, dir) = temp_db("up-type");
        add(&mut conn, args(None, "Task", Kind::Task)).unwrap(); // 2
        let ts = |conn: &Connection| -> (Option<String>, Option<String>) {
            conn.query_row(
                "SELECT work_type, refinement FROM nodes WHERE id = 2",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
        };
        let out = up(
            &mut conn,
            json!({"id": 2, "type": "Bug", "refinement": "Planned"}),
        )
        .unwrap();
        assert_eq!(
            out,
            "Updated SPOKE-2 Task: type none -> bug; refinement none -> planned\nNext: ready means an agent can claim it and start."
        );
        assert_eq!(ts(&conn), (Some("bug".into()), Some("planned".into())));
        up(
            &mut conn,
            json!({"id": 2, "type": "chore", "refinement": "ready"}),
        )
        .unwrap();
        assert_eq!(ts(&conn), (Some("chore".into()), Some("ready".into())));
        let status: String = conn
            .query_row("SELECT status FROM nodes WHERE id = 2", [], |r| r.get(0))
            .unwrap();
        assert_ne!(status, "done");
        let out = up(&mut conn, json!({"id": 2, "type": " ", "refinement": ""})).unwrap();
        assert_eq!(
            out,
            "Updated SPOKE-2 Task: type chore -> none; refinement ready -> none"
        );
        assert_eq!(ts(&conn), (None, None));
        let detail: String = conn
            .query_row(
                "SELECT detail FROM events WHERE node_id = 2 AND type = 'updated' ORDER BY id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(detail, "type cleared, refinement cleared");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn tracks_and_untracks_keeping_the_first_time() {
        let (mut conn, dir) = temp_db("up-tracked");
        add(&mut conn, args(None, "Task", Kind::Task)).unwrap(); // 2
        let tracked = |conn: &Connection| -> Option<String> {
            conn.query_row("SELECT tracked_at FROM nodes WHERE id = 2", [], |r| {
                r.get(0)
            })
            .unwrap()
        };
        assert_eq!(tracked(&conn), None);
        let out = up(&mut conn, json!({"id": 2, "tracked": true})).unwrap();
        assert_eq!(out, "Updated SPOKE-2 Task: tracked false -> true");
        let first = tracked(&conn).unwrap();
        conn.execute(
            "UPDATE nodes SET tracked_at = '2020-01-01T00:00:00Z' WHERE id = 2",
            [],
        )
        .unwrap();
        up(&mut conn, json!({"id": 2, "tracked": true})).unwrap();
        assert_eq!(tracked(&conn).as_deref(), Some("2020-01-01T00:00:00Z"));
        assert!(first.as_str() > "2020");
        let out = up(&mut conn, json!({"id": 2, "tracked": false})).unwrap();
        assert_eq!(out, "Updated SPOKE-2 Task: tracked true -> false");
        assert_eq!(tracked(&conn), None);
        let detail: String = conn
            .query_row(
                "SELECT detail FROM events WHERE node_id = 2 AND type = 'updated' ORDER BY id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(detail, "untracked");
        // Nothing else changed.
        let (status, priority): (String, Option<i64>) = conn
            .query_row("SELECT status, priority FROM nodes WHERE id = 2", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((status.as_str(), priority), ("open", None));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn rejects_bad_type_and_refinement() {
        let (mut conn, dir) = temp_db("up-type-bad");
        add(&mut conn, args(None, "Task", Kind::Task)).unwrap(); // 2
        let e = up(&mut conn, json!({"id": 2, "type": "bugg"})).unwrap_err();
        assert!(e.contains("bug, feature"), "{e}");
        let e = up(
            &mut conn,
            json!({"id": 2, "title": "X", "refinement": "soon"}),
        )
        .unwrap_err();
        assert!(e.contains("planned"), "{e}");
        assert_eq!(row(&conn, 2).0, "Task");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn notes_replace_append_and_clear() {
        let (mut conn, dir) = temp_db("up-notes");
        add(&mut conn, args(None, "Task", Kind::Task)).unwrap(); // 2
        assert_eq!(notes_row(&conn, 2), None);

        // Append with no existing notes.
        let out = up(&mut conn, json!({"id": 2, "notes_append": "  first  "})).unwrap();
        assert_eq!(
            out,
            "Updated SPOKE-2 Task: notes +5 chars\nNext: Recording progress? Claim it so other agents skip it."
        );
        // Each paragraph carries a stamp line (no agent label here).
        let unstamped = |conn: &Connection| -> String {
            let body = notes_row(conn, 2).unwrap();
            body.lines()
                .filter(|l| !(l.starts_with("-- 20") && l.ends_with(" --")))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(notes_row(&conn, 2).unwrap().starts_with("-- 20"));
        assert_eq!(unstamped(&conn), "first");

        // Append onto existing notes.
        up(&mut conn, json!({"id": 2, "notes_append": "second"})).unwrap();
        assert_eq!(unstamped(&conn), "first\n\nsecond");

        // Plain get only flags notes; notes:true shows the body.
        let plain = get_text(&conn, 2, false);
        assert!(plain.contains("+notes"), "{plain}");
        assert!(!plain.contains("second"), "{plain}");
        let full = get_text(&conn, 2, true);
        assert!(
            full.contains("NOTES\n-- 20") && full.contains("\nfirst\n\n-- 20"),
            "{full}"
        );

        // Replace.
        let out = up(&mut conn, json!({"id": 2, "notes": "replaced"})).unwrap();
        let old_len = "-- 2026-12-09 14:05 --\nfirst\n\n-- 2026-12-09 14:05 --\nsecond".len();
        assert_eq!(
            out,
            format!("Updated SPOKE-2 Task: notes replaced ({old_len} -> 8 chars)")
        );
        assert_eq!(notes_row(&conn, 2).as_deref(), Some("replaced"));

        // Replace when there were no notes at all.
        add(&mut conn, args(None, "Other", Kind::Task)).unwrap(); // 3
        up(&mut conn, json!({"id": 3, "notes": "fresh"})).unwrap();
        assert_eq!(notes_row(&conn, 3).as_deref(), Some("fresh"));

        // Empty string clears: the row stays, with an empty body (nothing is deleted).
        let out = up(&mut conn, json!({"id": 2, "notes": ""})).unwrap();
        assert_eq!(out, "Updated SPOKE-2 Task: notes cleared (8 chars)");
        assert_eq!(notes_row(&conn, 2).as_deref(), Some(""));
        assert!(!get_text(&conn, 2, false).contains("+notes"));
        assert!(get_text(&conn, 2, true).contains("(no notes)"));
        // Other node's notes untouched.
        assert_eq!(notes_row(&conn, 3).as_deref(), Some("fresh"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn kind_changes_follow_the_area_rules() {
        let (mut conn, dir) = temp_db("up-kind");
        add(&mut conn, args(None, "Home", Kind::Area)).unwrap(); // 2
        add(&mut conn, args(Some(2), "Chores", Kind::Task)).unwrap(); // 3 task under area
        add(&mut conn, args(Some(3), "Sweep", Kind::Task)).unwrap(); // 4 task under task
        add(&mut conn, args(Some(2), "Garage", Kind::Area)).unwrap(); // 5 area under area
        add(&mut conn, args(Some(2), "Old", Kind::Task)).unwrap(); // 6

        // task -> area under an area: ok.
        let out = up(&mut conn, json!({"id": 3, "kind": "area"}));
        // 3 holds a task child, which is not an area problem for kind=area.
        assert_eq!(out.unwrap(), "Updated SPOKE-3 Chores: kind task -> area");
        // Now 4 sits under an area; flip it back and verify the refusals.
        up(&mut conn, json!({"id": 3, "kind": "task"})).unwrap();

        // task -> area under a task: refused.
        let err = up(&mut conn, json!({"id": 4, "kind": "area"})).unwrap_err();
        assert!(err.contains("sits under the task SPOKE-3"), "{err}");

        // area -> task holding an area child: refused.
        let err = up(&mut conn, json!({"id": 2, "kind": "task"})).unwrap_err();
        assert!(err.contains("holds the area SPOKE-5 Garage"), "{err}");

        // done task -> area: refused.
        close(&mut conn, "SPOKE-6", SettableStatus::Done);
        let err = up(&mut conn, json!({"id": 6, "kind": "area"})).unwrap_err();
        assert!(err.contains("areas never finish"), "{err}");

        // root -> task: refused.
        let err = up(&mut conn, json!({"id": 1, "kind": "task"})).unwrap_err();
        assert!(err.contains("is the root"), "{err}");

        // Same-kind is a harmless no-op change; area with no area children -> task ok.
        up(&mut conn, json!({"id": 5, "kind": "task"})).unwrap();
        let kind: String = conn
            .query_row("SELECT kind FROM nodes WHERE id = 5", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kind, "task");
        // Refused changes wrote nothing.
        let kind: String = conn
            .query_row("SELECT kind FROM nodes WHERE id = 4", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kind, "task");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn rejects_bad_input_with_guidance() {
        let (mut conn, dir) = temp_db("up-errors");
        add(&mut conn, args(None, "Task", Kind::Task)).unwrap(); // 2
        let err = |conn: &mut Connection, v: serde_json::Value| up(conn, v).unwrap_err();

        assert!(err(&mut conn, json!({"id": 2})).contains("nothing to update"));
        assert!(
            err(
                &mut conn,
                json!({"id": 2, "notes": "a", "notes_append": "b"})
            )
            .contains("not both")
        );
        assert!(
            err(&mut conn, json!({"id": 2, "notes_append": ""})).contains("notes_append is empty")
        );
        assert!(
            err(&mut conn, json!({"id": 2, "notes_append": "   "}))
                .contains("notes_append is empty")
        );
        assert!(err(&mut conn, json!({"id": 2, "due": "next friday"})).contains("YYYY-MM-DD"));
        assert!(
            err(&mut conn, json!({"id": 2, "defer_until": "2026-13-45"})).contains("YYYY-MM-DD")
        );
        assert!(err(&mut conn, json!({"id": 2, "priority": 7})).contains("priority must be"));
        assert!(err(&mut conn, json!({"id": 2, "title": "   "})).contains("empty"));
        assert!(
            err(&mut conn, json!({"id": 99, "title": "x"})).contains("SPOKE-99 does not exist")
        );
        assert!(err(&mut conn, json!({"id": "bogus", "title": "x"})).contains("bogus"));
        // Nothing was written, no event logged.
        let events: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM events WHERE type = 'updated'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(events, 0);
        assert_eq!(row(&conn, 2).0, "Task");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn logs_updated_event_with_changed_fields() {
        let (mut conn, dir) = temp_db("up-event");
        add(&mut conn, args(None, "Task", Kind::Task)).unwrap(); // 2
        up(
            &mut conn,
            json!({"id": 2, "title": "T2", "priority": 0, "due": "", "aliases": [],
                   "notes_append": "x", "agent": "tester"}),
        )
        .unwrap();
        let (count, agent, detail): (i64, String, String) = conn
            .query_row(
                "SELECT COUNT(*), MAX(agent), MAX(detail) FROM events WHERE node_id = 2 AND type = 'updated'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            (count, agent.as_str(), detail.as_str()),
            (1, "tester", "title, priority, due, aliases, notes appended")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn stamp_header_uses_the_time_zone_and_the_agent() {
        let at = chrono::DateTime::parse_from_rfc3339("2026-12-09T14:05:30Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert_eq!(
            stamp_header(at, chrono_tz::UTC, Some("opus-red")),
            "-- 2026-12-09 14:05 opus-red --"
        );
        assert_eq!(
            stamp_header(at, chrono_tz::America::New_York, None),
            "-- 2026-12-09 09:05 --"
        );
        assert_eq!(
            stamp_header(at, chrono_tz::Asia::Tokyo, None),
            "-- 2026-12-09 23:05 --"
        );
    }
}
