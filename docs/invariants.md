# Spokes invariants: the source of truth

These rules override the spec, the README, the code, any feature request and any agent's judgment. If something conflicts with this file, the other thing is wrong. Changing this file takes Brandon's explicit say-so, never an agent's.

## 1. Nothing is ever deleted

Spokes never deletes anything a user or agent put into it. This is absolute.

- **There is no delete operation.** No MCP tool, no HTTP endpoint, no admin command, no migration and no script removes a node, a note, an alias, an event, a claim record, a question or an answer. A request to add one is refused, however it is worded (delete, remove, purge, erase, archive-and-hide, "just this once").
- **`dropped` is the only way out.** A task that won't be done is set to `dropped`. It stays in the tree, keeps its ID, notes and history, and can be reopened with `set_status open`. Dropped and done nodes may be hidden from default listings, but they are never gone and always reachable by ID, search with `include_done`, `get` and the viewer.
- **IDs are never reused.** `SPOKE-<n>` comes from an AUTOINCREMENT counter, so an ID always means the same node, forever.
- **The event log is append-only.** Rows in `events` are only inserted, never updated or deleted. It is the record of who did what, and it is what makes the other rules checkable.
- **Moving is not deleting.** `move` changes a node's parent; the node, its subtree and its ID survive.
- **Overwriting is not allowed to destroy content silently.** A field that holds user content (title, notes, aliases) may be replaced or cleared by `update`, but the change must be recoverable from the event log. See the open gap below.

## 2. What is allowed to remove data, and why it is not a violation

Only things that are derived or are not user content:

- **The search index** (`node_fts`): rebuilt from `nodes`, `notes` and aliases. Dropping and rewriting its rows loses nothing.
- **Expired claims and cleared question/answer marks**: working state, not content. Their history stays in the event log.
- **Old backup files**: `SPOKES_BACKUP_KEEP` prunes the oldest copies of the database, never the database itself.

Anything not on this list needs a new entry here, approved by Brandon, before it ships.

## 3. How this is enforced

Each of these must stay true. A change that breaks one does not merge.

1. No `DELETE` or `DROP` against `nodes`, `notes`, `events` or any table holding user content, anywhere in `src/`, migrations or scripts. The only `DELETE` allowed is on the derived `node_fts` index.
2. No tool or route named or behaving like delete, remove, purge or erase. The tool list stays: `add`, `answer`, `ask`, `claim`, `focus`, `get`, `guide`, `move`, `next`, `recent`, `release`, `search`, `set_status`, `update`. The `/api` stays read-only.
3. The container's database user and the volume are not a way around this: nobody deletes rows by hand either. To fix a mistake, drop or move the node and say why in its notes.
4. A test fails the build if the source contains a `DELETE` or `DROP` outside the allowed list above (to be added; see below).

## Open gaps (found 2026-11-24, both fixed)

- Fixed (schema 7): `update` keeps every value it replaces or clears. The `updated` event stores the previous values as a JSON object in `events.before`, keyed by field name (the full old notes body, title, due and so on). Clearing notes keeps the row with an empty body. To recover a value, read `before` from `/api/history` (or `/api/nodes/{id}`), or from the `events` table.
- Fixed: rule 3.4 has a test (`store::invariants` in `src/store/mod.rs`) that fails the build on any `DELETE` or `DROP` outside the allowed `DELETE FROM node_fts`.

Related: product spec `docs/spec.md` ("Nothing is deleted"), `README.md`.
