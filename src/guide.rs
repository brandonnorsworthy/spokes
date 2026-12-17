//! The text behind the `guide` tool: every state a node can be in, in one short page.
//! The connect-time instructions stay a few lines and point here ("call guide if unsure").

pub const GUIDE: &str = "\
SPOKES GUIDE: what every field and state means

THREE QUESTIONS, THREE FIELDS (they are independent; changing one never changes another)
  status      Is it finished?                 open, in_progress, waiting, done, dropped
  refinement  Can an agent start it yet?      idea, brainstormed, understood, planned, ready
  type        What kind of work is it?        bug, feature, chore, idea, epic, spike
refinement and type are optional labels. Leave them unset unless the user gave one or you know it.

STATUS (what happened to the work)
  open         nobody holds it; it can show up in next.
  in_progress  an agent claimed it (claim). Set by claim, not by hand.
  waiting      an agent asked the user a question (ask). Set by ask; answer reopens it.
  done         finished. set_status done. A repeating task comes back with its next due date.
  dropped      won't do. set_status dropped. There is no delete.
  Areas (kind area) never finish: they can be dropped but never done.
  Nothing closes over unfinished work. done and dropped are refused while anything under the node, at
  any depth, is unfinished: pass those ids in the same set_status call, or finish, drop or move them
  first. Close only what is really finished or unwanted: closing ends another agent's claim, so check
  the ones the refusal says are held. Reopening is refused under a done or dropped node unless that one
  is reopened in the same call.

REFINEMENT (how ready the work is to pick up; it stops at ready)
  idea          a rough thought; nothing is decided.
  brainstormed  options were explored; no choice yet.
  understood    what is wanted is clear and played back to the user.
  planned       a plan exists: ordered steps with a done-when for each.
  ready         an agent can claim it now and start.
  Once work starts, status carries it (claim -> in_progress -> done). Do not put started work back in refinement.
  Done and dropped nodes show none and match no refinement filter; the stored value returns on reopen.

TYPE (what kind of work)
  bug       something is broken.   feature  something new.   chore  upkeep, no behaviour change.
  idea      a thought to keep.     epic     a big goal; its children are the parts.
  spike     research that ends in a written answer in notes. Spikes under one parent are independent,
            so they can run in parallel. Finish one by notes_append of the findings, then set_status done;
            if it implies work, add that work as new nodes.

TRACKED (what the user follows)
  The user follows some nodes, usually an epic, and spokes-view lists the tracked ones with their progress.
  update tracked: true when the user asks to track a node; tracked: false stops it. search tracked: true
  lists them. It changes nothing about status, priority, focus or next.

LINKS (blocks and related)
  One task waiting on another elsewhere in the tree: update the waiting one with blocked_by: [\"SPOKE-39\"]
  (or update the other with blocks: [...]). Plain connections: related: [...]. add takes blocked_by and
  related too. unlink: [ids] removes every link between this node and each id (the history keeps it).
  A task is blocked while any node that blocks it, or blocks a parent above it, is not done or dropped.
  next and its FOCUS section skip blocked tasks; search state: blocked lists them; the line says blocked.
  A blocked task can be claimed, but set_status done on it is refused until its blockers are done or
  dropped (dropped is allowed): finish them, or unlink if the dependency no longer holds. A node
  blocked by several parts is a gate: it closes only when all are done. Closing a blocker says what it
  unblocks. get prints \"Blocked by:\", \"Blocks:\" and \"Related:\" lines with each status (\"Blocked by 2 of
  3 still open:\" for several). A link to itself, to an unknown id or one that makes a cycle is refused.

STRUCTURE
  Everything is one tree; each node has one parent. A parent with ordered: true holds steps and only the
  first unfinished step is actionable (marked <- next). A project is simply a task with children.
  Position always means something. Ordered parent: it is the sequence. Unordered parent: it ranks the
  siblings within a priority level, so next lists same-level work in tree order (the order get shows).
  To rank a task higher, move it up (move before a sibling); priority still comes first.

HOW AN AGENT WORKS A TASK
  next -> claim (use one agent label all session) -> do it, notes_append as you go -> set_status done.
  notes_append puts a header line above each paragraph (-- 2026-12-09 14:05 your-agent --): the server
  adds the date, time and your label, so do not type them. notes (replace) and add are not stamped.
  Stuck or need a decision: ask (it waits for the user), do not guess. Giving up: release with a note.
  Adding: search first, then add with 2 to 5 aliases; pass the user's own words in source. A second
  unfinished node with the same title under one parent is refused (case, accents, punctuation and
  spacing ignored; done and dropped siblings do not count), on add, move and a rename with update.
  add's reply names likely duplicates anywhere in the tree (\"Possible duplicates of ...\"): if one is
  the same work, use it and drop the new node. To insert a step, pass before or after a sibling id
  on add (parent can then be left out); without either the node goes last. To add several nodes
  under an existing node (a plan for a task that exists), pass parent and children with no title.

FINDING LEFTOVER WORK
  next is a queue: it hides what sits under a held or waiting parent. search lists all of it. When next lists
  nothing it says what hides work (\"Hiding work: 2 claimed by others (search state: claimed)\"). Leave
  query out and pass state: stalled (a claim ran out), claimed (a live claim), in_progress (both),
  waiting (on the user), open (nobody holds it), children_done (nothing open beneath, a subtask
  done, the task itself unfinished) or under_closed (unfinished under a done or dropped task, which
  only older data can have: move it, close it or reopen what is above) or blocked (waiting on an
  unfinished blocker; next counts these when it lists nothing). claimed_by lists what one
  agent label holds; untouched_days the tasks idle that long. scope narrows it, filters combine, and each line names the holder and the
  expiry. When you finish work, search for other open nodes it covers and close them or note them.

HINTS
  A reply may end with a line starting \"Next: \". It is a hint from the node's current state: the next
  step of an ordered parent, or that all steps are done so the parent can be closed; on get, next and
  notes_append, a reminder to claim an open task nobody holds before working on it (claim sets
  in_progress; there is no set_status in_progress); on claim of a task with open children, their ids,
  so you claim the subtask you are working on too, or the user's own words to read; on a refused claim,
  where to find other work. After other writes: on add, the first step of a plan, a node placed ahead of the next step, a task left under the
  root, tasks without aliases and a missing agent label; on release with nothing written down, a hand-off note to add; on ask
  and answer, the call that comes next; on move, a changed next step or a parent left finished; on update of refinement, what the next level needs (not at ready); on
  a search by state, how to take over a stalled task or close a finished parent. It appears
  only when the state calls for it. Follow it unless you know better; it never repeats what you just
  did. When document nudges are on, get also says when an epic or project has no roadmap page or
  its roadmap is many changes behind, and closing a spike says when it has no takeaway page.

DOCUMENTS
  A node can carry one roadmap page and one takeaway page: self-contained HTML that Spokes View opens
  behind a button. update document {kind, html, title} attaches one (a new version; older ones are
  kept), get lists them with how many changes the subtree had since, get document: \"roadmap\" reads
  one. Call guide with topic: \"documents\" for the standard a page must meet before you write one.

SEARCHING
  Several keywords at once, as alternatives. A typed id (958, #958, SPOKE-958) puts that node first,
  even if it is done or dropped. Nodes matching more of the rarer words rank first; by default
  (match: \"best\") much weaker matches are left out and counted. match: \"any\" lists every node with
  any keyword, match: \"all\" only nodes with every keyword. \"(matched 2 of 3: a, b)\" says which words a
  partial match had. \"+N more ... Pass offset: 10\" gives the next page. Paths (in search
  and get) show the last 3 ancestors with ids (\"… / Spokes (SPOKE-5) / agent-feedback (SPOKE-182)\");
  Ancestor titles over 40 chars are cut with \"…\" (ids stay whole). full_paths: true shows all, uncut.
  get: a long outline ends \"+N more not shown. Pass offset: 60\"; get with that offset is the next page.
  get also prints one line of who and when: \"Created 2026-11-23 by opus-x. Claimed 2026-12-01 14:02 by sonnet-a. Done 2026-12-02 09:10 by sonnet-a, 19h 8m after first claim.\"

READING A LINE
  A node line is: id, kind or status, then flags, then the title. Flags, in the order they appear:
  area / task        what it is (get and search lines; an open task in an outline shows just \"open\").
  open, done, ...    the status when it is not plain open; \"by NAME\" after in_progress names who holds it.
  p1..p4             priority: 1 urgent, 2 high, 3 normal, 4 low. Children inherit it (get shows only a level set on the node itself).
  bug, planned, ...  the type, then the refinement, when set.
  focus #3           place 3 on the focus list.
  due Nov 20         the deadline. due today on the day itself, overdue Nov 10 once it has passed.
  (after parent's Nov 20)  its own due date is later than a deadline above it.
  deferred until X   hidden from next until that date.
  repeats            a repeating task: done brings it back with the next due date.
  ordered            its children are steps, to do in order.
  (2/5)              two of its five children are done (areas show none).
  +notes             a notes body exists; get notes: true reads it.
  +source            the user's original words are kept; get notes: true shows them.
  +roadmap           a roadmap page is attached: get document: \"roadmap\" returns it (a condensed status).
  +takeaway          a takeaway page is attached (a spike's findings): get document: \"takeaway\".
  tracked            the user follows it (get adds \"Tracked since DATE\").
  blocked            a task waiting on an unfinished blocker (its own, or a parent's): next skips it.
  unplanned          an open task with no children and no notes, so nobody has written anything down
                     for it yet. Not a refinement value, and never shown on areas, repeating tasks or
                     ordered steps.
  <- next            in an outline: the one step of an ordered parent that is actionable now.
  next: SPOKE-9 T    in next: the step of an ordered project to do now.
  NEEDS YOU          top of next: waiting (a question for the user), answered (the user replied;
                     claim it and read the notes) or stalled (a claim ran out; take it over).
  FOCUS, DUE SOON, UP NEXT  the sections of next; STALE lists untouched 41d (idle that long).
  held by X until T  a live claim (get says \"claimed by X until T\"); claim by X expired ... is a stalled one.
  (matched 2 of 3: a, b), alias \"x\"  why a search hit matched; in PATH is where it sits.
  (no children), (3 dropped not shown)  end of an outline.";

/// `guide` topic `documents`: the standard for roadmap and takeaway pages, and how they are
/// stored and shown. Kept in step with `docs/documents.md`.
pub const DOCUMENTS: &str = "\
SPOKES GUIDE: documents (roadmap and takeaway pages)

WHAT
  roadmap   on an epic, a project with several steps, or an area: where the work stands. Refreshed as
            it moves.
  takeaway  on a spike, as it closes: what was found. Written once. The written answer still goes in
            notes; the page is the version a person would rather look at.
  One current page per kind per node. Attaching again adds a version; every older one stays readable
  (get document: \"roadmap\", document_version: 2). A page is a dated snapshot: get shows how many
  changes the node's subtree had since, and Spokes View shows its age and that count.

HOW
  update {id, document: {kind: \"roadmap\", html: \"<!DOCTYPE html>...\", title: optional}}
  get {id}                          lists documents: version, date, size, changes since
  get {id, document: \"roadmap\"}    the current HTML (document_version for an older one)
  Limits: one whole HTML page, at most 512 KiB.

THE PAGE IS SHOWN SEALED OFF
  Spokes View opens it in a sandbox with a strict policy: inline script runs, but nothing loads from
  the network (no CDN, no Tailwind CDN, no web fonts, no remote images, no fetch) and the page cannot
  reach the viewer. Put everything in the one file: inline <style>, <script>, <svg>, data: images.
  Use system fonts (system-ui, sans-serif).

A ROADMAP ANSWERS AT A GLANCE: where are we, what is moving, what is left, what needs me?
  1 Headline band: one plain sentence on where things stand, and 2 to 4 big numbers that prove it.
  2 The journey: an inline SVG route of stations from start to finished, each proven (done and
    tested), built but not proven, or not started, with a clear \"we are here\". Every roadmap has it.
  3 Milestones of provable progress, each with the proof that makes it done (not just \"coded\").
  4 In flight: what is moving right now, and who has it.
  5 What's left, in order. Steps that need the user stand out with a label (never colour alone) and
    say exactly what the user does.
  6 Risks and open questions, biggest unknown first, with what would settle it.
  7 Already done: a short list.
  8 Footer: \"Snapshot of <date>\", where the facts came from (Spokes ids, repos), the node id.

A TAKEAWAY HAS
  The answer first (one sentence, then why); the question asked; the evidence with numbers and at
  least one graphic; the options weighed and which won; what it means next (follow-up work with ids,
  what is still unknown); a footer with date, sources and the node id.

HOW EVERY PAGE READS
  Plain language for the user, not for agents (ids only as small references). Graphics carry the
  message. Light and dark from the system theme (color-scheme: light dark). Readable at 375 px wide:
  no fixed widths, wide diagrams scroll inside their own box. Real headings, role=\"img\" and a <title>
  on each SVG. Honest: built but untested is never drawn as done. Bespoke: each project's page may look
  completely different, as long as it meets the above.

WHEN (while document nudges are on, the default)
  Make a roadmap when an epic, project or area gets a plan of several steps; refresh it when a milestone
  is proven, the plan changes, or get says it is many changes behind. Attach a takeaway when a spike
  closes. When nudges are off, make one only when the user asks.";

/// The text for a `guide` topic, or the main guide when none is given.
pub fn topic(name: Option<&str>) -> Result<&'static str, String> {
    match name.map(|n| n.trim().to_ascii_lowercase()).as_deref() {
        None | Some("") | Some("all") | Some("main") => Ok(GUIDE),
        Some("documents" | "document" | "roadmap" | "roadmaps" | "takeaway" | "takeaways") => {
            Ok(DOCUMENTS)
        }
        Some(other) => Err(format!(
            "guide has no topic \"{other}\". Topics: documents (roadmap and takeaway pages). Leave topic out for the main guide."
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::{DOCUMENTS, GUIDE, topic};

    /// Every label a node line can carry (`format::LABELS`) is explained in the guide.
    #[test]
    fn explains_every_label_a_line_can_show() {
        for label in crate::format::LABELS {
            assert!(GUIDE.contains(label), "guide misses the label {label:?}");
        }
    }
    use crate::model::{Refinement, WorkType};

    /// The guide must name every refinement, type and status the server accepts, so a new
    /// value cannot ship without being explained.
    #[test]
    fn documents_topic_holds_the_standard() {
        assert_eq!(topic(None).unwrap(), GUIDE);
        assert_eq!(topic(Some("Roadmaps")).unwrap(), DOCUMENTS);
        assert!(topic(Some("pizza")).unwrap_err().contains("documents"));
        for part in [
            "Headline band",
            "journey",
            "we are here",
            "Milestones",
            "What's left",
            "Footer",
            "512 KiB",
            "network",
        ] {
            assert!(DOCUMENTS.contains(part), "documents topic misses {part}");
        }
        assert!(GUIDE.contains("topic: \"documents\""));
    }

    #[test]
    fn explains_hints() {
        assert!(GUIDE.contains("HINTS"));
        assert!(GUIDE.contains(crate::hints::PREFIX.trim_end()));
    }

    #[test]
    fn names_every_value_the_server_accepts() {
        for r in Refinement::ALL {
            assert!(GUIDE.contains(r.as_str()), "guide misses refinement {r}");
        }
        for t in WorkType::ALL {
            assert!(GUIDE.contains(t.as_str()), "guide misses type {t}");
        }
        for s in ["open", "in_progress", "waiting", "done", "dropped"] {
            assert!(GUIDE.contains(s), "guide misses status {s}");
        }
    }
}
