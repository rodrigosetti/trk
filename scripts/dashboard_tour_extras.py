#!/usr/bin/env python3
"""Append a second real PTY chapter: interactive filing, links and gated actions."""
import json
import os

from dashboard_tour import Capture, ROOT, create, trk


def main():
    ids = json.loads((ROOT / ".trk/tour-ids.json").read_text())
    guide = create("Inspect the ferry boarding guide")
    trk("link", guide, "http://127.0.0.1:8766/guide.html", "-l", "Local fictional guide")
    guide_dir = ROOT / ".trk/spec"
    guide_dir.mkdir(exist_ok=True)
    (guide_dir / "guide.html").write_text(
        '<!doctype html><html lang="en"><meta charset="utf-8">'
        '<title>Harbor fictional boarding guide</title><h1>Harbor boarding guide</h1>'
        '<p>Fictional offline demonstration. Consult the dock board for tide times.</p></html>\n'
    )
    c = Capture(append=True)
    try:
        c.chapter("07 / Contextual controls: real editor filing and local links; no public navigation.")
        c.dashboard()
        c.key("c", 3)
        c.expect("+++")
        c.key('ggdGi+++\rtitle = "Check the ferry legend"\rpriority = "P3"\rtype = "change"\repic = ""\rdifficulty = ""\rtags = ["docs"]\r[[fields]]\rname = "scope"\rtext = "Review the fictional ferry legend."\r[[fields]]\rname = "acceptance_criteria"\rtext = "All legend labels are readable."\r+++\r', 4)
        c.key("\x1b", 0.5)
        c.key(":wq\r", 3)
        c.find("ferry legend")
        c.key("\r", 3)
        c.expect("All legend labels")
        c.key("\x1b", 1)
        c.find(guide)
        c.key("l", 3)
        c.expect("opened http://127.0.0.1:8766/guide.html")
        c.key("\r", 2)
        # Hit the actual rendered URL, not a guessed or injected control.
        for y, line in enumerate(c.screen.display):
            x = line.find("http://127.0.0.1:8766/guide.html")
            if x >= 0:
                c.key(f"\x1b[<0;{x + 2};{y + 1}M\x1b[<0;{x + 2};{y + 1}m", 3)
                break
        else:
            raise RuntimeError("Local guide URL was not visible for clicking")
        c.expect("opened http://127.0.0.1:8766/guide.html")
        c.key("\x1b", 1)
        c.find(ids["decision"])
        c.key("v", 3)
        c.expect("instructions (required):")
        c.expect("Start replacement if original is gone: OFF")
        c.key("Inspect the tide note", 1)
        c.key("\t", 2)
        c.expect("Start replacement if original is gone: ON")
        c.expect("Inspect the tide note")
        c.key("\x1b", 1)
        c.key("\r", 3)
        c.key("J", 3)
        c.key("\x1b", 1)
        c.key("w", 2)
        c.key("\t", 2)
        c.key("\x1b[C\x1b[D", 2)
        c.key("\r", 3)
        c.expect("no occupied issue")
        c.key("\x1b", 1)
        c.key("T", 2)
        c.key("G", 3)
        c.key("llll", 3)
        c.key("hhhh", 2)
        c.key("\x1b[6~\x1b[5~g", 2)
        c.key("\x1b", 1)
        c.key("\x03", 1)
        c.chapter("Complete / Harbor landed locally. Human supervision and live sessions remain explicit prerequisites.")
        c.command("exit", 0.5)
    finally:
        c.save()
        os.close(c.fd)
    print("Appended real contextual chapter")


def filters():
    ids = json.loads((ROOT / ".trk/tour-ids.json").read_text())
    c = Capture(append=True)
    try:
        c.chapter("08 / Folded epic matches and combined text/tag filters. Escape restores the folds.")
        c.command(f"trk edit {ids['blocked']} --add-tag docs --json | jq '.data | {{id, tags}}'", 2)
        c.dashboard()
        c.find("Print")
        c.key("\x1b", 1)  # clear text, retain issue focus
        c.key("k", 1)  # its epic header
        c.key("\r", 2)  # fold the unfiltered epic
        c.key("/Print\r", 3)  # matching folded descendants are revealed
        c.key("T", 2)
        c.key("jj\r", 3)  # docs, combined with existing text
        c.expect("Print dock signs")
        c.key("\x1b", 3)  # both filters clear, original epic fold returns
        c.key("\r", 2)  # unfold selected epic header
        c.key("q", 1)
        c.chapter("End / Real output only. See the feature index for human-only and live-session prerequisites.")
        c.command("exit", 0.5)
    finally:
        c.save()
        os.close(c.fd)
    print("Appended folded-match and combined-filter chapter")


def receipt():
    ids = json.loads((ROOT / ".trk/tour-ids.json").read_text())
    c = Capture(append=True)
    try:
        c.chapter("09 / Completed work leaves the live TUI list. Inspect its retained real landing receipt with the CLI.")
        query = (
            '.data | .gate_result.attestations["branch:land"] as $land | '
            '{id, state, close_reason, gate: .gate_result.accepted.gate, '
            'outcome: .gate_result.evidence.observation.outcome, '
            'stage: $land.operation.stage, verification_exit: $land.operation.verification_result, '
            'accepted: $land.evidence.accepted_oid, verified: $land.evidence.verified_oid, '
            'published: $land.evidence.published_oid}'
        )
        import shlex
        c.command(f"trk show {ids['story']} --json | jq {shlex.quote(query)}", 6)
        c.command("trk queue log --lines 20", 3)
        c.chapter("End / No watcher was started; its log is empty. The retained receipt proves the real local landing.")
        c.command("exit", 0.5)
    finally:
        c.save()
        os.close(c.fd)
    print("Appended retained landing receipt chapter")


if __name__ == "__main__":
    main()
    filters()
    receipt()
