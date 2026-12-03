"""Read-only inventory and payload scan. Outputs counts, sizes and timings only."""
import argparse
from pathlib import Path
import shutil
import sqlite3
import time

GIB = 1024**3


def quote(name):
    return '"' + name.replace('"', '""') + '"'


def check_space():
    if shutil.disk_usage("/").free < 8 * GIB:
        raise SystemExit("BLOCKED: less than 8 GiB free on /")


def scan(connection, table, keys, pause):
    table = quote(table)
    key_count = len(keys)
    order = ", ".join(keys)
    descending = ", ".join(key + " DESC" for key in keys)
    key_expression = keys[0] if key_count == 1 else f"({order})"
    placeholders = ", ".join("?" for _ in keys)
    bound = "?" if key_count == 1 else f"({placeholders})"
    ceiling = connection.execute(
        f"SELECT {order} FROM {table} ORDER BY {descending} LIMIT 1"
    ).fetchone()
    count = payload = pages = 0
    longest = 0.0
    scan_start = time.monotonic()
    last = None
    limit = 512
    if ceiling is None:
        return count, payload, time.monotonic() - scan_start, pages, longest
    while True:
        check_space()
        lower = f" AND {key_expression} > {bound}" if last is not None else ""
        sql = (
            f"SELECT {order}, * FROM {table} "
            f"WHERE {key_expression} <= {bound}{lower} ORDER BY {order} LIMIT ?"
        )
        keys_and_limit = (*ceiling, *(last or ()), limit)
        page_start = time.monotonic()
        connection.set_progress_handler(lambda: time.monotonic() - page_start > 1.5, 1000)
        page_count = page_payload = 0
        new_last = last
        cursor = connection.cursor()
        interrupted = False
        try:
            for row in cursor.execute(sql, keys_and_limit):
                new_last = row[:key_count]
                page_count += 1
                page_payload += sum(
                    len(value) if isinstance(value, bytes) else len(value.encode()) if isinstance(value, str) else 8 if value is not None else 0
                    for value in row[key_count:]
                )
                if time.monotonic() - page_start > 1.5:
                    break
        except sqlite3.OperationalError as error:
            if error.sqlite_errorcode != sqlite3.SQLITE_INTERRUPT or limit == 1:
                raise
            interrupted = True
        finally:
            cursor.close()
            connection.set_progress_handler(None, 0)
        elapsed = time.monotonic() - page_start
        longest = max(longest, elapsed)
        pages += 1
        if interrupted:
            limit = max(1, limit // 2)
            time.sleep(pause)
            continue
        if page_count == 0:
            break
        last = new_last
        count += page_count
        payload += page_payload
        if last == ceiling:
            break
        if elapsed < 0.08:
            limit = min(8192, limit * 2)
        elif elapsed > 0.4:
            limit = max(1, limit // 2)
        time.sleep(pause)
    return count, payload, time.monotonic() - scan_start, pages, longest


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("database", type=Path)
    parser.add_argument("--dbstat", action="store_true", help="small snapshot only")
    parser.add_argument("--pause", type=float, default=0.005)
    args = parser.parse_args()
    check_space()
    path = args.database.expanduser().resolve()
    print("sqlite", sqlite3.sqlite_version, "file_bytes", path.stat().st_size, flush=True)
    connection = sqlite3.connect(path.as_uri() + "?mode=ro", uri=True, timeout=1)
    connection.execute("PRAGMA query_only=ON")
    connection.execute("PRAGMA temp_store=MEMORY")
    connection.execute("PRAGMA cache_size=-32768")
    stats = {}
    if args.dbstat:
        # The app snapshot is small and quiescent.
        for table, size in connection.execute(
            "SELECT name, sum(pgsize) FROM dbstat GROUP BY name"
        ):
            stats[table] = size
    tables = connection.execute(
        "SELECT name, wr, type FROM pragma_table_list WHERE schema='main' "
        "AND type IN ('table','virtual','shadow') AND name != 'sqlite_schema' "
        "ORDER BY name"
    ).fetchall()
    key_columns = {
        table: [quote(name) for (name,) in connection.execute(
            "SELECT name FROM pragma_table_info(?) WHERE pk > 0 ORDER BY pk", (table,)
        )] if without_rowid else ["rowid"]
        for table, without_rowid, _ in tables
    }
    # Keep transcript and credential TEXT byte-exact and avoid decoding it.
    connection.text_factory = bytes
    print("table\ttype\trows\tpayload_B\tseconds\tpages\tmax_page_s\tdbstat_B", flush=True)
    start = time.monotonic()
    for table, without_rowid, kind in tables:
        keys = key_columns[table]
        if without_rowid:
            # PK types are mixed (FTS idx has integer + BLOB, config and
            # embedding vectors have TEXT). Correct the binding at comparison.
            connection.text_factory = str if table in (
                "history_embedding_vectors", "conversation_history_fts_config",
                "app_artifacts_fts_config",
            ) else bytes
        count, payload, seconds, pages, longest = scan(connection, table, keys, args.pause)
        connection.text_factory = bytes
        print(f"{table}\t{kind}\t{count}\t{payload}\t{seconds:.3f}\t{pages}\t{longest:.3f}\t{stats.get(table, 0)}", flush=True)
    connection.close()
    print(f"total_s\t{time.monotonic() - start:.3f}", flush=True)


if __name__ == "__main__":
    main()
