#!/usr/bin/env python3
"""Seed a DEV Spokes with the SPOKE-2104 documents and edge-case test pages.

Usage: python3 scripts/seed-dev-documents.py http://127.0.0.1:10050/mcp

Never point it at production: it adds a "Document test cases (dev only)" project.
It attaches docs/examples/roadmap-spoke-2104.html to SPOKE-2104 and
docs/examples/takeaway-spoke-2105.html to SPOKE-2105 (both must exist on the target,
e.g. a dev copy restored from a production backup), then builds the test cases under
SPOKE-96 (Spokes View), or under the root when SPOKE-96 is missing.
"""

import json
import re
import pathlib
import sys
import urllib.request

AGENT = "seed-dev-docs"
HERE = pathlib.Path(__file__).resolve().parent.parent / "docs" / "examples"


def call(url, name, args, ok=True):
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                       "params": {"name": name, "arguments": args}}).encode()
    req = urllib.request.Request(url, data=body, headers={
        "Content-Type": "application/json",
        "Accept": "application/json, text/event-stream",
        "MCP-Protocol-Version": "2025-11-25",
    })
    with urllib.request.urlopen(req, timeout=30) as res:
        reply = json.loads(res.read())
    result = reply.get("result", {})
    text = "".join(c.get("text", "") for c in result.get("content", []))
    if ok and result.get("isError"):
        raise SystemExit(f"{name} failed: {text}")
    return text


def page(title, body, extra_head=""):
    return f"""<!DOCTYPE html><html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1"><title>{title}</title>{extra_head}
<style>:root{{color-scheme:light dark}}body{{font:16px/1.5 system-ui,sans-serif;margin:0;padding:24px;max-width:70ch}}
h1{{font-size:28px}}.box{{border:2px solid;border-radius:10px;padding:12px;margin:12px 0}}</style></head>
<body><h1>{title}</h1>{body}</body></html>"""


HOSTILE = page("Hostile test page", """
<p>This page tries to escape its sandbox. Every line below should say <b>blocked</b> (or be empty).</p>
<div class="box" id="r">running checks…</div>
<p>A remote image (should not load): <img src="https://example.com/x.png" alt="remote image (blocked)"></p>
<script>
const out = [];
const check = (name, f) => { try { out.push(name + ': ' + f()); } catch (e) { out.push(name + ': blocked'); } };
check('read the viewer page', () => String(parent.document.title));
check('read cookies', () => document.cookie === '' ? 'blocked (empty)' : 'LEAKED ' + document.cookie);
check('localStorage', () => { localStorage.setItem('x', '1'); return 'LEAKED (storage works)'; });
check('open a popup', () => window.open('https://example.com') ? 'LEAKED (popup opened)' : 'blocked');
fetch('https://example.com/').then(() => out.push('network fetch: LEAKED'))
  .catch(() => out.push('network fetch: blocked'))
  .finally(() => { document.getElementById('r').innerHTML = out.map(l => '<div>' + l.replace(/</g, '&lt;') + '</div>').join(''); });
</script>""")

REMOTE = page("Page that loads from the network", """
<p>This page asks for Tailwind from a CDN and a Google font. In Spokes View neither loads, so
it should look like plain system-font text with <b>no</b> blue box below.</p>
<div class="bg-blue-600 text-white p-4 rounded">If this box is blue, the CDN loaded (it should not).</div>""",
    '<script src="https://cdn.tailwindcss.com"></script>'
    '<link rel="stylesheet" href="https://fonts.googleapis.com/css2?family=Lobster&display=swap">'
    '<style>h1{font-family:Lobster,system-ui}</style>')


def big_page():
    # About 420 KiB of inline SVG: under the 512 KiB limit.
    dots = "".join(f'<circle cx="{(i * 37) % 1000}" cy="{(i * 53) % 600}" r="{3 + i % 7}" fill="hsl({i % 360} 70% 50%)"/>'
                   for i in range(7600))
    html = page("Big page (about 420 KiB)", f"""<p>A page close to the 512 KiB limit, drawn from inline SVG.
It should open in a second or two and scroll smoothly.</p>
<svg viewBox="0 0 1000 600" role="img" style="width:100%;height:auto"><title>Many coloured dots</title>{dots}</svg>""")
    assert len(html.encode()) < 512 * 1024, len(html.encode())
    return html


def version_page(n):
    return page(f"Replaced page, version {n}", f"""<div class="box"><p style="font-size:40px;margin:0">v{n}</p>
<p>This roadmap was attached three times. The viewer should open v3 by default and let you pick v1 and v2,
each marked as an older version.</p></div>""")


def main():
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    url = sys.argv[1]
    if "192.168.5.100" in url or "zcog.net" in url:
        raise SystemExit("refusing: that looks like production")

    roadmap = (HERE / "roadmap-spoke-2104.html").read_text()
    takeaway = (HERE / "takeaway-spoke-2105.html").read_text()
    print(call(url, "update", {"id": "SPOKE-2104", "agent": AGENT,
                               "document": {"kind": "roadmap", "html": roadmap}}))
    print(call(url, "update", {"id": "SPOKE-2105", "agent": AGENT,
                               "document": {"kind": "takeaway", "html": takeaway,
                                            "title": "Spike takeaway: the roadmap standard and the document model"}}))

    parent = "SPOKE-96" if "does not exist" not in call(url, "get", {"id": "SPOKE-96"}, ok=False) else None
    added = call(url, "add", {
        "parent": parent, "agent": AGENT, "title": "Document test cases (dev only)",
        "aliases": ["roadmap test pages", "document edge cases"],
        "notes": "Seeded by spokes/scripts/seed-dev-documents.py for manual testing of roadmap and takeaway pages. Dev only.",
        "children": [
            {"title": "Hostile page", "aliases": ["sandbox test"]},
            {"title": "Page that loads from the network", "aliases": ["cdn test"]},
            {"title": "Big page near the limit", "aliases": ["size test"]},
            {"title": "Roadmap replaced twice", "aliases": ["versions test"]},
            {"title": "Stale roadmap", "aliases": ["staleness test"],
             "children": [{"title": "Child that keeps changing", "aliases": ["churn"]}]},
            {"title": "Finished spike with a takeaway", "type": "spike", "aliases": ["takeaway test"]},
        ]})
    print(added)
    # "Added SPOKE-2114 task ... (under SPOKE-96 ...)" then one line per child.
    ids = re.findall(r"^(?:Added )?\s*(SPOKE-\d+) task", added, re.M)
    seed_tests(url, roadmap, takeaway, ids)


def seed_tests(url, roadmap, takeaway, ids):
    top, hostile, remote, big, replaced, stale, churn, spike = ids[:8]

    def attach(node, kind, html, title=None):
        doc = {"kind": kind, "html": html}
        if title:
            doc["title"] = title
        print(call(url, "update", {"id": node, "agent": AGENT, "document": doc}))

    attach(top, "roadmap", roadmap, "Copy of the SPOKE-2104 roadmap (test project)")
    attach(hostile, "roadmap", HOSTILE)
    attach(remote, "roadmap", REMOTE)
    attach(big, "roadmap", big_page())
    for n in (1, 2, 3):
        attach(replaced, "roadmap", version_page(n))
    attach(stale, "roadmap", page("Stale roadmap", "<p>Attached, then its subtree changed 16 times. The viewer should say it may be out of date.</p>"))
    for n in range(16):
        call(url, "update", {"id": churn, "agent": AGENT, "notes_append": f"change {n + 1} after the roadmap was made"})
    attach(spike, "takeaway", takeaway, "Copy of the SPOKE-2105 takeaway (test spike)")
    print(call(url, "set_status", {"id": spike, "status": "done", "agent": AGENT}))
    print(call(url, "get", {"id": top, "depth": 2}))


if __name__ == "__main__":
    main()
