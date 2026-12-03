"""Read short, descending rowid pages from the live history database."""
import collections
import itertools
import json
import os
from pathlib import Path
import sqlite3

os.umask(0o077)
corpus = Path(__file__).resolve().parent / "corpus"
corpus.mkdir(exist_ok=True, mode=0o700)
db = Path.home() / ".local/share/patterm-server/history.db"
counts = collections.Counter()
programs = {}
with sqlite3.connect(db.as_uri() + "?mode=ro", uri=True, timeout=1) as conn:
    high = conn.execute("select max(rowid) from conversation_messages").fetchone()[0]
    for end in itertools.count(high, -4000):
        if end <= 0 or len(programs) >= 450:
            break
        rows = conn.execute("""
            select kind, tool_input_summary, redaction_count
            from conversation_messages
            where rowid > ? and rowid <= ? and tool_name like '%execute'
              and tool_name like '%patterm%execute'
              and tool_input_summary is not null
            order by rowid desc
        """, (end - 4000, end)).fetchall()
        counts["pages"] += 1
        for kind, raw, redactions in rows:
            if redactions:
                counts["redacted_rows_skipped"] += 1
                continue
            try:
                payload = json.loads(raw)
                code = payload.get("code") if isinstance(payload, dict) else None
                if not isinstance(code, str) or not code.strip():
                    counts["no_program"] += 1
                    continue
                code.encode("utf-8")
            except (ValueError, UnicodeError):
                counts["invalid_or_capped_input"] += 1
                continue
            if code in programs:
                counts["duplicates"] += 1
                continue
            programs[code] = {"id": f"history-{len(programs) + 1:03}", "code": code}
            counts[kind] += 1
            if len(programs) == 450:
                break

with (corpus / "programs.jsonl").open("w") as out:
    for row in programs.values():
        print(json.dumps(row), file=out)
print(json.dumps({"programs": len(programs), **counts}, sort_keys=True))
