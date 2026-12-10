//! Links between nodes (SPOKE-209, SPOKE-236): `blocks` (B blocks A, so A waits on B) and
//! `related` (undirected, stored once). A link is never deleted: unlinking sets `removed_at`.
//!
//! A task is blocked while an active `blocks` link points at it, or at one of its ancestors,
//! from a node that is not done or dropped. The `blocked` column of [`super::NODE_COLS`]
//! carries that, so every listing can show and skip blocked work.

use std::collections::HashSet;

use rusqlite::{Connection, params};

use super::{ancestors, cut_title, db_err, log_event, require, touch};
use crate::model::{Node, NodeId, Status};

/// SQL for "node `$n` is blocked", for the table aliased `$n`: unfinished, with an unfinished
/// blocker on itself or on any ancestor.
macro_rules! blocked_sql {
    ($n:literal) => {
        concat!(
            "(",
            $n,
            ".status NOT IN ('done', 'dropped') AND EXISTS (
               WITH RECURSIVE bk_up(id) AS (
                 SELECT ",
            $n,
            ".id
                 UNION ALL
                 SELECT p.parent_id FROM nodes p JOIN bk_up ON p.id = bk_up.id
                  WHERE p.parent_id IS NOT NULL)
               SELECT 1 FROM bk_up
                 JOIN links l ON l.to_id = bk_up.id AND l.type = 'blocks' AND l.removed_at IS NULL
                 JOIN nodes b ON b.id = l.from_id AND b.status NOT IN ('done', 'dropped')))"
        )
    };
}

/// How many nodes one `get` link line names before `(+N more)`.
const LINE_CAP: usize = 5;

/// Which way a link reads from the node asked about.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Direction {
    BlockedBy,
    Blocks,
    Related,
}

impl Direction {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Direction::BlockedBy => "blocked_by",
            Direction::Blocks => "blocks",
            Direction::Related => "related",
        }
    }

    /// `blocked by`, `blocks`, `related to`: how an event or reply names the link.
    fn phrase(self) -> &'static str {
        match self {
            Direction::BlockedBy => "blocked by",
            Direction::Blocks => "blocks",
            Direction::Related => "related to",
        }
    }

    fn reverse(self) -> Direction {
        match self {
            Direction::BlockedBy => Direction::Blocks,
            Direction::Blocks => Direction::BlockedBy,
            Direction::Related => Direction::Related,
        }
    }

    /// The stored link type: `related`, or `blocks` for either direction of a block.
    pub(crate) fn kind(self) -> &'static str {
        match self {
            Direction::Related => "related",
            _ => "blocks",
        }
    }
}

/// An active link, seen from one node.
#[derive(Clone, Debug)]
pub(crate) struct Linked {
    pub id: NodeId,
    pub title: String,
    pub status: Status,
    pub direction: Direction,
}

impl Linked {
    /// `SPOKE-39 Migrate LibreChat (open)`, the title cut like a path entry.
    fn show(&self) -> String {
        format!(
            "{} {} ({})",
            self.id,
            cut_title(&self.title),
            self.status.as_str()
        )
    }
}

/// Every active link of `id`, oldest first.
pub(crate) fn active_links(conn: &Connection, id: NodeId) -> Result<Vec<Linked>, String> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT l.type, l.from_id = ?1, o.id, o.title, o.status
               FROM links l
               JOIN nodes o ON o.id = CASE WHEN l.from_id = ?1 THEN l.to_id ELSE l.from_id END
              WHERE (l.from_id = ?1 OR l.to_id = ?1) AND l.removed_at IS NULL
              ORDER BY l.id",
        )
        .map_err(db_err)?;
    let rows = stmt
        .query_map(params![id.0], |r| {
            let kind: String = r.get(0)?;
            let from_me: bool = r.get(1)?;
            let status: String = r.get(4)?;
            Ok(Linked {
                id: NodeId(r.get(2)?),
                title: r.get(3)?,
                status: status.parse().unwrap_or(Status::Open),
                direction: match (kind.as_str(), from_me) {
                    ("related", _) => Direction::Related,
                    (_, true) => Direction::Blocks,
                    (_, false) => Direction::BlockedBy,
                },
            })
        })
        .and_then(|r| r.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(db_err)?;
    Ok(rows)
}

/// The nodes that block `id` through links of its own and are not done or dropped.
pub(crate) fn unfinished_blockers(conn: &Connection, id: NodeId) -> Result<Vec<Node>, String> {
    let ids = blocker_ids(conn, id, true)?;
    ids.into_iter().map(|b| require(conn, b)).collect()
}

fn blocker_ids(conn: &Connection, id: NodeId, unfinished: bool) -> Result<Vec<NodeId>, String> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT b.id FROM links l JOIN nodes b ON b.id = l.from_id
              WHERE l.to_id = ?1 AND l.type = 'blocks' AND l.removed_at IS NULL
                AND (?2 = 0 OR b.status NOT IN ('done', 'dropped'))
              ORDER BY l.id",
        )
        .map_err(db_err)?;
    stmt.query_map(params![id.0, i64::from(unfinished)], |r| {
        Ok(NodeId(r.get(0)?))
    })
    .and_then(|r| r.collect())
    .map_err(db_err)
}

/// The nearest node, `id` first and then its ancestors, that has an unfinished blocker,
/// with that blocker: what a claim on a blocked task names.
pub(crate) fn first_blocker(conn: &Connection, id: NodeId) -> Result<Option<(Node, Node)>, String> {
    let mut chain = vec![require(conn, id)?];
    chain.extend(ancestors(conn, id)?.into_iter().rev());
    for node in chain {
        if let Some(b) = unfinished_blockers(conn, node.id)?.into_iter().next() {
            return Ok(Some((node, b)));
        }
    }
    Ok(None)
}

/// The nodes `blocker` has an active `blocks` link to.
fn blocked_by_me(conn: &Connection, blocker: NodeId) -> Result<Vec<NodeId>, String> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT to_id FROM links WHERE from_id = ?1 AND type = 'blocks' AND removed_at IS NULL
              ORDER BY id",
        )
        .map_err(db_err)?;
    stmt.query_map(params![blocker.0], |r| Ok(NodeId(r.get(0)?)))
        .and_then(|r| r.collect())
        .map_err(db_err)
}

/// A node and the blockers it still has.
pub(crate) type StillBlocked = (Node, Vec<NodeId>);

/// After these nodes were closed: the unfinished nodes that were waiting on them, split into
/// those that are now free and those with other blockers left (`blocker ids`).
pub(crate) fn after_close(
    conn: &Connection,
    closed: &[NodeId],
) -> Result<(Vec<Node>, Vec<StillBlocked>), String> {
    let mut freed: Vec<Node> = Vec::new();
    let mut still: Vec<StillBlocked> = Vec::new();
    let mut seen: HashSet<NodeId> = HashSet::new();
    for &c in closed {
        for to in blocked_by_me(conn, c)? {
            if !seen.insert(to) {
                continue;
            }
            let node = require(conn, to)?;
            if node.status.is_closed() {
                continue;
            }
            let left: Vec<NodeId> = unfinished_blockers(conn, to)?
                .into_iter()
                .map(|b| b.id)
                .collect();
            if left.is_empty() {
                // Still blocked through an ancestor: not actionable yet, and nothing to say.
                if !node.blocked {
                    freed.push(node);
                }
            } else {
                still.push((node, left));
            }
        }
    }
    Ok((freed, still))
}

/// What `get` prints under the timing line: up to three lines, each only when non-empty.
pub(crate) fn get_lines(conn: &Connection, id: NodeId) -> Result<Vec<String>, String> {
    let all = active_links(conn, id)?;
    let mut out = Vec::new();
    for (dir, label) in [
        (Direction::BlockedBy, "Blocked by"),
        (Direction::Blocks, "Blocks"),
        (Direction::Related, "Related"),
    ] {
        let of: Vec<&Linked> = all.iter().filter(|l| l.direction == dir).collect();
        if of.is_empty() {
            continue;
        }
        let head = if dir == Direction::BlockedBy && of.len() >= 2 {
            let open = of.iter().filter(|l| !l.status.is_closed()).count();
            format!("{label} {open} of {} still open", of.len())
        } else {
            label.to_string()
        };
        let mut items: Vec<String> = of.iter().take(LINE_CAP).map(|l| l.show()).collect();
        if of.len() > LINE_CAP {
            items.push(format!("(+{} more)", of.len() - LINE_CAP));
        }
        out.push(format!("{head}: {}", items.join(", ")));
    }
    Ok(out)
}

/// The links an `update` or `add` call asks for, each list as node ids.
#[derive(Default)]
pub(crate) struct Spec {
    pub blocked_by: Vec<NodeId>,
    pub blocks: Vec<NodeId>,
    pub related: Vec<NodeId>,
    pub unlink: Vec<NodeId>,
}

impl Spec {
    pub(crate) fn is_empty(&self) -> bool {
        self.blocked_by.is_empty()
            && self.blocks.is_empty()
            && self.related.is_empty()
            && self.unlink.is_empty()
    }

    fn others(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.blocked_by
            .iter()
            .chain(&self.blocks)
            .chain(&self.related)
            .chain(&self.unlink)
            .copied()
    }
}

/// Parses a list of id arguments, refusing a bad one by name.
pub(crate) fn parse_ids(
    field: &str,
    raw: Option<&[crate::model::IdArg]>,
) -> Result<Vec<NodeId>, String> {
    let mut out: Vec<NodeId> = Vec::new();
    for r in raw.unwrap_or_default() {
        let id = r.parse().map_err(|e| format!("{field}: {e}"))?;
        if !out.contains(&id) {
            out.push(id);
        }
    }
    Ok(out)
}

/// Applies `spec` to `id` inside the caller's transaction: unlinks first, then links. Returns
/// one reply phrase per change (`blocked by SPOKE-39 Migrate LibreChat (open)`). Any refusal
/// is an `Err`; the caller drops the transaction, so nothing is written.
pub(crate) fn apply(
    tx: &Connection,
    id: NodeId,
    spec: &Spec,
    agent: Option<&str>,
    now: &str,
) -> Result<Vec<String>, String> {
    let me = require(tx, id)?;
    for other in spec.others() {
        if other == id {
            return Err(format!(
                "{id} {} can't be linked to itself. Nothing was changed.",
                me.title
            ));
        }
        require(tx, other).map_err(|e| format!("{e} Nothing was changed."))?;
    }
    let mut parts = Vec::new();
    for &other in &spec.unlink {
        parts.extend(unlink(tx, id, other, agent, now)?);
    }
    for (list, dir) in [
        (&spec.blocked_by, Direction::BlockedBy),
        (&spec.blocks, Direction::Blocks),
        (&spec.related, Direction::Related),
    ] {
        for &other in list {
            parts.push(link(tx, id, other, dir, agent, now)?);
        }
    }
    Ok(parts)
}

fn unlink(
    tx: &Connection,
    id: NodeId,
    other: NodeId,
    agent: Option<&str>,
    now: &str,
) -> Result<Vec<String>, String> {
    let current: Vec<Linked> = active_links(tx, id)?
        .into_iter()
        .filter(|l| l.id == other)
        .collect();
    if current.is_empty() {
        return Ok(vec![format!("not linked to {other}")]);
    }
    tx.execute(
        "UPDATE links SET removed_at = ?3, removed_by = ?4
          WHERE removed_at IS NULL
            AND ((from_id = ?1 AND to_id = ?2) OR (from_id = ?2 AND to_id = ?1))",
        params![id.0, other.0, now, agent],
    )
    .map_err(db_err)?;
    let mut parts = Vec::new();
    for l in &current {
        let there = format!("{} {}", l.direction.reverse().phrase(), id);
        log_event(
            tx,
            id,
            now,
            agent,
            "unlinked",
            &format!("{} {other}", l.direction.phrase()),
        )
        .map_err(db_err)?;
        log_event(tx, other, now, agent, "unlinked", &there).map_err(db_err)?;
        parts.push(format!("no longer {}", l.phrase_show()));
    }
    touch(tx, id, now).map_err(db_err)?;
    touch(tx, other, now).map_err(db_err)?;
    Ok(parts)
}

impl Linked {
    fn phrase_show(&self) -> String {
        format!("{} {}", self.direction.phrase(), self.show())
    }
}

fn link(
    tx: &Connection,
    id: NodeId,
    other: NodeId,
    dir: Direction,
    agent: Option<&str>,
    now: &str,
) -> Result<String, String> {
    let existing = active_links(tx, id)?
        .into_iter()
        .find(|l| l.id == other && l.direction == dir);
    if let Some(l) = existing {
        return Ok(format!("already {}", l.phrase_show()));
    }
    // A `blocks` link goes from the blocker to the blocked node.
    let (from, to) = match dir {
        Direction::BlockedBy => (other, id),
        _ => (id, other),
    };
    tx.execute(
        "INSERT INTO links (from_id, to_id, type, created_at, agent) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![from.0, to.0, dir.kind(), now, agent],
    )
    .map_err(db_err)?;
    if dir != Direction::Related {
        check_cycle(tx, from, to)?;
    }
    log_event(
        tx,
        id,
        now,
        agent,
        "linked",
        &format!("{} {other}", dir.phrase()),
    )
    .map_err(db_err)?;
    log_event(
        tx,
        other,
        now,
        agent,
        "linked",
        &format!("{} {id}", dir.reverse().phrase()),
    )
    .map_err(db_err)?;
    touch(tx, id, now).map_err(db_err)?;
    touch(tx, other, now).map_err(db_err)?;
    let o = require(tx, other)?;
    Ok(Linked {
        id: o.id,
        title: o.title,
        status: o.status,
        direction: dir,
    }
    .phrase_show())
}

/// What a node waits on: the unfinished blockers of itself and of its ancestors, and its own
/// unfinished children (a parent cannot close before them). Each edge says why.
fn waits_on(conn: &Connection, n: NodeId) -> Result<Vec<(NodeId, String)>, String> {
    let mut out = Vec::new();
    for b in unfinished_blockers(conn, n)? {
        out.push((b.id, format!("{n} is blocked by {}", b.id)));
    }
    for a in ancestors(conn, n)?.into_iter().rev() {
        for b in unfinished_blockers(conn, a.id)? {
            out.push((
                b.id,
                format!("{n} is inside {}, which is blocked by {}", a.id, b.id),
            ));
        }
    }
    for c in super::children(conn, n)? {
        if !c.status.is_closed() {
            out.push((c.id, format!("{n} can't close before its child {}", c.id)));
        }
    }
    Ok(out)
}

/// Refuses the `blocks` link `blocker` -> `blocked` (already inserted) when it closes a loop of
/// waiting: from the blocker, following what each node waits on leads back to the blocker.
fn check_cycle(conn: &Connection, blocker: NodeId, blocked: NodeId) -> Result<(), String> {
    let (a, b) = (require(conn, blocker)?, require(conn, blocked)?);
    if a.status.is_closed() || b.status.is_closed() {
        return Ok(());
    }
    let mut seen: HashSet<NodeId> = HashSet::new();
    let mut path: Vec<String> = Vec::new();
    if walk(conn, blocker, blocker, &mut seen, &mut path)? {
        return Err(format!(
            "{blocked} can't be blocked by {blocker}: that would make a cycle ({}). Nothing was changed.",
            path.join("; ")
        ));
    }
    Ok(())
}

fn walk(
    conn: &Connection,
    at: NodeId,
    start: NodeId,
    seen: &mut HashSet<NodeId>,
    path: &mut Vec<String>,
) -> Result<bool, String> {
    for (next, why) in waits_on(conn, at)? {
        path.push(why);
        if next == start {
            return Ok(true);
        }
        if seen.insert(next) && walk(conn, next, start, seen, path)? {
            return Ok(true);
        }
        path.pop();
    }
    Ok(false)
}
