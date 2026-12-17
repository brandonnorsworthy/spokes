# Documents: roadmaps and spike takeaways

A node can carry a **document**: one self-contained HTML page that an agent writes and Spokes View shows behind a button. There are two kinds.

| Kind | Put it on | What it is for |
|---|---|---|
| `roadmap` | An epic, a project with several steps, or an area | Where the work stands: what is done, what is in flight, what is left, and what needs the user. Refreshed as the work moves. |
| `takeaway` | A spike (research that ends in an answer), usually as it closes | What was found: the answer, the evidence, the options weighed, and what happens next. Written once, rarely refreshed. |

The written answer still goes in notes. The document is the version a person would rather look at.

## The document model

- **One current document per kind per node.** Attaching another one of the same kind adds a new version. Every earlier version is kept and can still be read by number (nothing in Spokes is deleted).
- **A snapshot, not a live view.** A document shows what was true when it was written. Spokes counts the changes in the node's subtree since then (`changes since`), and the viewer shows that count and the document's age, so a stale roadmap is obvious.
- **Limits:** at most 512 KiB of UTF-8 HTML; it must be a full HTML page (`<!DOCTYPE html>` or `<html>`). Title up to 200 characters, defaulting to the node's title.
- **Attach:** `update` with `document: {kind, html, title?}`. Other fields can change in the same call.
- **Read:** `get` lists a node's documents (kind, version, date, size, changes since). `get` with `document: "roadmap"` returns the current HTML, and `document_version` picks an older one.
- **Over HTTP:** `/api/nodes/{id}` lists them; `/api/nodes/{id}/documents/{kind}` lists the versions; `/api/nodes/{id}/documents/{kind}/{version|latest}` returns one version as JSON (`document` holds its number, title, size, date and agent; `html` the page). `/api/info` says whether nudges are on.

## How it is shown, and what that means for the page

Spokes View opens a document in a full-screen frame served with a strict content policy:

- **No network at all.** Every request out of the page is blocked: no CDN (so no Tailwind CDN), no web fonts, no remote images, no fetch. Put everything in the file: inline `<style>`, inline `<script>`, inline `<svg>`, and `data:` images.
- **Scripts run, sandboxed.** Inline JavaScript works (for drawing a diagram from data, tabs, toggles), but the page has no access to Spokes View, its cookies or storage, and cannot open popups or navigate the viewer.
- **System fonts.** Use `system-ui, sans-serif` (and `ui-monospace` for code). A font link silently falls back.

## The standard every roadmap meets

A roadmap answers, in this order and at a glance: **where are we, what is moving, what is left, and what needs me?**

1. **Headline band.** One plain sentence saying where things stand ("Halfway: storage works, the viewer is next"), then 2 to 4 big numbers that prove it (steps done of total, milestones proven, stops that need the user).
2. **The journey.** A diagram (inline SVG) of the work as a route of stations from start to finished, each marked **proven** (done and tested), **built, not proven**, or **not started**, with a clear "we are here". This is the one graphic every roadmap has.
3. **Milestones of provable progress.** The work cut into a few milestones, each with how it is proven ("an agent attached a roadmap over MCP and read it back"), not just "coded". A milestone is done only when its proof has happened.
4. **In flight.** What is being worked on right now, and by whom.
5. **What's left, in order.** The remaining steps as an ordered list. Steps that need the user stand out (colour plus a label, never colour alone), and say what exactly the user does.
6. **Risks and open questions.** The biggest unknown first, with what would settle it.
7. **Already done.** A short list, so progress is visible without reading the history.
8. **Footer.** "Snapshot of <date>", where the facts came from (Spokes ids, repos), and the node id it belongs to.

And in how it reads:

- **Plain language.** Written for the user, not for agents: no hashes, branch names or jargon unless the user uses them. Spokes ids may appear as small references, not as the main text.
- **Graphics carry the message.** The journey and the progress bars should tell the story to someone who reads nothing else.
- **Light and dark.** Follow the system theme (`color-scheme: light dark` and `light-dark()` or a `prefers-color-scheme` block). Check contrast in both.
- **Phone width.** Readable at 375 px wide: no fixed widths, wide diagrams scroll sideways inside their own box (say so in a caption), tap targets at least 40 px.
- **Accessible.** Real headings, `role="img"` and a `<title>` on each SVG describing what it shows, status never shown by colour alone.
- **Honest.** Built-but-untested is never drawn as done. Say what is unknown.
- **Bespoke.** Each project's roadmap can look completely different (colours, metaphor, layout) as long as it meets the above. Pick a look that fits the project.

## The standard every spike takeaway meets

1. **The answer first.** One sentence with the decision or finding, then a short paragraph on why.
2. **What was asked.** The question the spike set out to answer.
3. **The evidence.** What was tried, measured or read, with the numbers. At least one graphic (a comparison chart, a diagram of the design, a before and after).
4. **Options weighed.** Each option with its trade-offs, and which one won and why.
5. **What it means next.** The follow-up work it creates (with Spokes ids when they exist), and what is still unknown.
6. **Footer.** Date, sources, the node id.

Same rules as a roadmap for plain language, light and dark, phone width, accessibility and no network.

## When to make or refresh one

Agents are nudged by default (the server's `SPOKES_ENCOURAGE_DOCS`, on unless set to `0`). With the nudges on:

- **Make a roadmap** when an epic, project or area gets a plan of several steps; **refresh it** when a milestone is proven or the plan changes, and when Spokes says it is many changes behind.
- **Attach a takeaway** when a spike closes.

With the nudges off, agents are not prompted, but documents still work when the user asks for one.
