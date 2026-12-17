//! Documents: one self-contained HTML page per kind (`roadmap`, `takeaway`) on a node,
//! versioned. Attaching again adds a version; no version is ever changed or removed
//! (`docs/invariants.md` rule 1), so every older page stays readable by number.
//!
//! The standard a page should meet, and how Spokes View shows it, is in
//! `docs/documents.md` and `guide` topic `documents`.

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::model::NodeId;
use crate::tools::args::DocumentArg;

/// Largest page accepted, in bytes of UTF-8.
pub const MAX_BYTES: usize = 512 * 1024;
/// Longest title, in characters.
pub const MAX_TITLE: usize = 200;
/// Changes in a node's subtree after which a roadmap counts as stale in hints.
pub const STALE_CHANGES: i64 = 15;

/// What a document is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocKind {
    Roadmap,
    Takeaway,
}

impl DocKind {
    pub const ALL: [DocKind; 2] = [DocKind::Roadmap, DocKind::Takeaway];

    pub fn as_str(self) -> &'static str {
        match self {
            DocKind::Roadmap => "roadmap",
            DocKind::Takeaway => "takeaway",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "roadmap" => Ok(DocKind::Roadmap),
            "takeaway" => Ok(DocKind::Takeaway),
            other => Err(format!(
                "document kind must be \"roadmap\" or \"takeaway\", not \"{other}\"."
            )),
        }
    }
}

/// A validated document, ready to store.
#[derive(Debug)]
pub struct CleanDoc {
    pub kind: DocKind,
    pub title: Option<String>,
    pub html: String,
    /// The page names something on the network, which the viewer blocks.
    pub loads_remote: bool,
}

/// Checks a document argument before anything is written.
pub fn clean(arg: &DocumentArg) -> Result<CleanDoc, String> {
    let kind = DocKind::parse(&arg.kind)?;
    let html = arg.html.trim();
    if html.is_empty() {
        return Err("document html is empty. Pass the whole page.".to_string());
    }
    if html.len() > MAX_BYTES {
        return Err(format!(
            "document html is {} KiB; the limit is {} KiB. Shrink it (inline SVG instead of large data: images, less repeated markup).",
            html.len().div_ceil(1024),
            MAX_BYTES / 1024
        ));
    }
    let head: String = html
        .chars()
        .take(512)
        .collect::<String>()
        .to_ascii_lowercase();
    if html
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t' | '\u{c}'))
    {
        return Err(not_a_page("binary data (a file, not text)"));
    }
    if !(head.starts_with("<!doctype html") || head.contains("<html")) {
        return Err(not_a_page(looks_like(&head)));
    }
    let title = match arg.title.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(t) if t.chars().count() > MAX_TITLE => {
            return Err(format!(
                "document title is longer than {MAX_TITLE} characters."
            ));
        }
        Some(t) => Some(t.to_string()),
    };
    Ok(CleanDoc {
        kind,
        title,
        loads_remote: loads_remote(html),
        html: html.to_string(),
    })
}

/// The refusal for anything that is not a whole HTML page, naming what it looks like.
fn not_a_page(what: &str) -> String {
    format!(
        "document html must be a whole, self-contained HTML page (like an artifact), starting with <!DOCTYPE html> or <html>; this looks like {what}. Markdown, JSON, plain text, images and other files are not accepted: build the page as HTML with inline CSS, script and SVG, or put plain findings in notes instead. Nothing was saved."
    )
}

/// A rough guess at what a refused document is, from its start (already lowercased).
fn looks_like(head: &str) -> &'static str {
    let h = head.trim_start();
    if h.starts_with('{') || h.starts_with('[') {
        "JSON"
    } else if h.starts_with("data:") || h.starts_with("ivbor") || h.starts_with("/9j/") {
        "an encoded image or file"
    } else if h.starts_with("http://") || h.starts_with("https://") || h.starts_with("file:") {
        "a link (send the page itself, not its address)"
    } else if h.starts_with("<svg") {
        "a bare SVG (wrap it in a page)"
    } else if h.starts_with('<') {
        "an HTML fragment (the page needs its <html> wrapper)"
    } else if h.starts_with('#')
        || h.starts_with("- ")
        || h.starts_with("* ")
        || h.contains("\n## ")
    {
        "Markdown"
    } else {
        "plain text"
    }
}

/// Whether the page tries to load something from the network (a script, stylesheet,
/// font or image by URL), which Spokes View's policy blocks. Links to click are fine.
pub fn loads_remote(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    let compact: String = lower.chars().filter(|c| !c.is_whitespace()).collect();
    ["src=\"http", "src='http", "src=http", "src=\"//", "src='//"]
        .iter()
        .any(|p| compact.contains(p))
        || compact.contains("url(http")
        || compact.contains("url(\"http")
        || compact.contains("url('http")
        || compact.contains("url(//")
        || compact.contains("@import")
        || lower.split("<link").skip(1).any(|tag| {
            let tag = tag.split('>').next().unwrap_or("");
            tag.contains("stylesheet") && (tag.contains("http") || tag.contains("//"))
        })
}

/// Stores a new version, logs it as a `document` event and returns its number. The
/// version remembers that event's id, so "changes since" counts the events after it
/// exactly, even ones made in the same second.
pub fn attach(
    conn: &Connection,
    id: NodeId,
    doc: &CleanDoc,
    node_title: &str,
    agent: Option<&str>,
    now: &str,
) -> rusqlite::Result<i64> {
    let version: i64 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) + 1 FROM documents WHERE node_id = ?1 AND kind = ?2",
        params![id.0, doc.kind.as_str()],
        |r| r.get(0),
    )?;
    super::log_event(
        conn,
        id,
        now,
        agent,
        "document",
        &format!(
            "{} v{version} attached ({})",
            doc.kind.as_str(),
            size(doc.html.len() as i64)
        ),
    )?;
    let event_id = conn.last_insert_rowid();
    conn.execute(
        "INSERT INTO documents (node_id, kind, version, title, html, created_at, agent, event_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            id.0,
            doc.kind.as_str(),
            version,
            doc.title.as_deref().unwrap_or(node_title),
            doc.html,
            now,
            agent,
            event_id
        ],
    )?;
    Ok(version)
}

/// One version of a document, without its HTML.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct VersionInfo {
    pub version: i64,
    pub title: String,
    pub bytes: i64,
    /// UTC instant it was attached.
    pub created_at: String,
    pub agent: Option<String>,
    /// The `document` event that recorded the attach (changes are counted after it).
    #[serde(skip)]
    pub event_id: i64,
}

/// The current version of one kind on a node, with how many versions exist and how
/// much the node's subtree has changed since.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DocSummary {
    pub kind: &'static str,
    #[serde(flatten)]
    pub current: VersionInfo,
    pub versions: i64,
    /// Changes (events) on the node or beneath it after this version was attached.
    pub changes_since: i64,
}

fn version_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<VersionInfo> {
    Ok(VersionInfo {
        version: r.get(0)?,
        title: r.get(1)?,
        bytes: r.get(2)?,
        created_at: r.get(3)?,
        agent: r.get(4)?,
        event_id: r.get(5)?,
    })
}

/// Every version of one kind on a node, newest first.
pub fn versions(
    conn: &Connection,
    id: NodeId,
    kind: DocKind,
) -> rusqlite::Result<Vec<VersionInfo>> {
    conn.prepare_cached(
        "SELECT version, title, length(CAST(html AS BLOB)), created_at, agent, event_id
         FROM documents WHERE node_id = ?1 AND kind = ?2 ORDER BY version DESC",
    )?
    .query_map(params![id.0, kind.as_str()], version_from_row)?
    .collect()
}

/// The current document of each kind a node has (roadmap first).
pub fn summaries(conn: &Connection, id: NodeId) -> rusqlite::Result<Vec<DocSummary>> {
    let mut out = Vec::new();
    for kind in DocKind::ALL {
        let all = versions(conn, id, kind)?;
        if let Some(current) = all.first().cloned() {
            let changes_since = changes_since(conn, id, current.event_id)?;
            out.push(DocSummary {
                kind: kind.as_str(),
                current,
                versions: all.len() as i64,
                changes_since,
            });
        }
    }
    Ok(out)
}

/// Whether the node has any document of this kind.
pub fn has(conn: &Connection, id: NodeId, kind: DocKind) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM documents WHERE node_id = ?1 AND kind = ?2)",
        params![id.0, kind.as_str()],
        |r| r.get(0),
    )
}

/// Events on the node or any node beneath it after the event `after` (a version's attach).
/// Claims, releases and the focus list are left out: they say who holds work, not how it
/// moved.
pub fn changes_since(conn: &Connection, id: NodeId, after: i64) -> rusqlite::Result<i64> {
    conn.query_row(
        "WITH RECURSIVE sub(id) AS (
           SELECT ?1 UNION ALL SELECT n.id FROM nodes n JOIN sub ON n.parent_id = sub.id
         )
         SELECT COUNT(*) FROM events
         WHERE node_id IN (SELECT id FROM sub) AND id > ?2
           AND type NOT IN ('claimed', 'released', 'focus')",
        params![id.0, after],
        |r| r.get(0),
    )
}

/// One version's HTML (`None` for the current one), or `None` when there is no such version.
pub fn read(
    conn: &Connection,
    id: NodeId,
    kind: DocKind,
    version: Option<i64>,
) -> rusqlite::Result<Option<(VersionInfo, String)>> {
    let sql = "SELECT version, title, length(CAST(html AS BLOB)), created_at, agent, event_id, html
               FROM documents WHERE node_id = ?1 AND kind = ?2";
    let row = |r: &rusqlite::Row<'_>| Ok((version_from_row(r)?, r.get::<_, String>(6)?));
    match version {
        Some(v) => conn
            .query_row(
                &format!("{sql} AND version = ?3"),
                params![id.0, kind.as_str(), v],
                row,
            )
            .optional(),
        None => conn
            .query_row(
                &format!("{sql} ORDER BY version DESC LIMIT 1"),
                params![id.0, kind.as_str()],
                row,
            )
            .optional(),
    }
}

/// `14.2 KiB`, `812 B`.
pub fn size(bytes: i64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arg(kind: &str, html: &str) -> DocumentArg {
        DocumentArg {
            kind: kind.to_string(),
            html: html.to_string(),
            title: None,
        }
    }

    #[test]
    fn clean_accepts_a_page_and_refuses_the_rest() {
        let ok = clean(&arg(
            "Roadmap",
            "  <!DOCTYPE html><html><body>hi</body></html>",
        ))
        .unwrap();
        assert_eq!(ok.kind, DocKind::Roadmap);
        assert!(ok.html.starts_with("<!DOCTYPE"));
        assert!(clean(&arg("takeaway", "<html lang=en></html>")).is_ok());
        assert!(
            clean(&arg("notes", "<html></html>"))
                .unwrap_err()
                .contains("roadmap")
        );
        assert!(clean(&arg("roadmap", "   ")).unwrap_err().contains("empty"));
        for (input, says) in [
            ("# markdown\n\nhi", "looks like Markdown"),
            ("{\"a\": 1}", "looks like JSON"),
            ("data:image/png;base64,iVBOR", "encoded image"),
            ("iVBORw0KGgoAAAANSUhEUg", "encoded image"),
            ("https://claude.ai/artifact/x", "a link"),
            ("<svg viewBox='0 0 1 1'></svg>", "bare SVG"),
            ("<div>part of a page</div>", "HTML fragment"),
            ("just some words", "plain text"),
            ("<!DOCTYPE html>\u{0}\u{1}PK", "binary data"),
        ] {
            let err = clean(&arg("roadmap", input)).unwrap_err();
            assert!(err.contains(says), "{input:?}: {err}");
            assert!(err.contains("self-contained HTML page"), "{err}");
            assert!(err.contains("Nothing was saved"), "{err}");
        }
        let big = format!("<!DOCTYPE html>{}", "x".repeat(MAX_BYTES));
        assert!(
            clean(&arg("roadmap", &big))
                .unwrap_err()
                .contains("512 KiB")
        );
        let fits = format!("<!DOCTYPE html>{}", "x".repeat(MAX_BYTES - 15));
        assert!(clean(&arg("roadmap", &fits)).is_ok());
        let mut long = arg("roadmap", "<html></html>");
        long.title = Some("t".repeat(MAX_TITLE + 1));
        assert!(clean(&long).unwrap_err().contains("title"));
    }

    #[test]
    fn remote_loads_are_spotted_but_links_are_not() {
        assert!(loads_remote(
            r#"<script src="https://cdn.tailwindcss.com"></script>"#
        ));
        assert!(loads_remote(r#"<img src = 'http://x/y.png'>"#));
        assert!(loads_remote(
            r#"<link href="https://fonts.googleapis.com/css2" rel="stylesheet">"#
        ));
        assert!(loads_remote("<style>@import url(foo.css)</style>"));
        assert!(loads_remote(
            "<div style=\"background:url(https://x/y.png)\">"
        ));
        assert!(!loads_remote(
            r#"<a href="https://example.com">site</a><img src="data:image/png;base64,AA">"#
        ));
        assert!(!loads_remote(r#"<link rel="preconnect" href="x">"#));
    }

    #[test]
    fn size_reads_well() {
        assert_eq!(size(812), "812 B");
        assert_eq!(size(14_541), "14.2 KiB");
    }
}
