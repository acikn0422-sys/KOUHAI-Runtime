#!/usr/bin/env python3
"""Independent, local, read-only verification of Canonical Archive -> Memory Core.

No message bodies are printed or written to reports. External references are never
opened. FTS5's write-shaped integrity command runs only in an in-memory snapshot.
The source Archive is read under its lock and is never recovered or migrated.
"""
from __future__ import annotations

import argparse
from collections import Counter
import fcntl
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import stat
import sys
from urllib.parse import quote

from verify_real_import import (ARTIFACT_MAX, SOURCE_MAX, content_digest,
                                source_range_check, semantic_check, NumberLexeme)

ROOT = Path(__file__).resolve().parents[1]
# Unicode White_Space property used by Rust str::trim. Python additionally treats
# U+001C..U+001F as whitespace; these must not silently disappear in this verifier.
WHITE_SPACE = "\t\n\v\f\r \u0085\u00a0\u1680\u2000\u2001\u2002\u2003\u2004\u2005\u2006\u2007\u2008\u2009\u200a\u2028\u2029\u202f\u205f\u3000"


class Failure(Exception):
    """Only constant, body-free diagnostic codes cross the reporting boundary."""


def require(condition, code):
    if not condition:
        raise Failure(code)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def compact(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode()


def safe_path(path):
    require(path.is_absolute() and ".." not in path.parts, "absolute_path_required")
    cursor = Path(path.anchor)
    for part in path.parts[1:]:
        cursor /= part
        require(not cursor.is_symlink(), "symlink_path_rejected")
    return path


def read(path, limit=ARTIFACT_MAX):
    safe_path(path)
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as stream:
        info = os.fstat(stream.fileno())
        require(stat.S_ISREG(info.st_mode), "regular_file_required")
        require(info.st_size <= limit, "file_size_limit")
        data = stream.read(limit + 1)
        require(len(data) <= limit, "file_size_limit")
        return data


def fingerprint(root):
    """Scope is the explicitly supplied storage root; do not follow symlinks."""
    result = {}
    for current, directories, names in os.walk(root, followlinks=False):
        for name in sorted(directories + names):
            path = Path(current) / name
            info = path.lstat()
            require(not stat.S_ISLNK(info.st_mode), "symlink_storage_entry")
            mode = stat.S_IMODE(info.st_mode)
            require(mode == (0o700 if stat.S_ISDIR(info.st_mode) else 0o600),
                    "storage_entry_not_private")
            if stat.S_ISREG(info.st_mode):
                result[str(path.relative_to(root))] = {
                    "sha256": sha(read(path, 1024 * 1024 * 1024)), "bytes": info.st_size,
                    "mode": mode, "inode": info.st_ino, "mtime_ns": info.st_mtime_ns}
            else:
                require(stat.S_ISDIR(info.st_mode), "unexpected_storage_entry")
    return result


def readonly_database(path):
    safe_path(path)
    for suffix in ("-journal", "-wal", "-shm"):
        sidecar = Path(str(path) + suffix)
        require(not sidecar.exists() or sidecar.stat().st_size == 0,
                "recovery_or_wal_state_present")
    connection = sqlite3.connect("file:" + quote(str(path), safe="/") + "?mode=ro&immutable=1", uri=True)
    connection.execute("PRAGMA query_only=ON")
    connection.row_factory = sqlite3.Row
    return connection


def schema_check(connection):
    require(connection.execute("PRAGMA user_version").fetchone()[0] == 2, "core_schema_version")
    migrations = [(1, ROOT / "migrations/001_initial.sql"), (2, ROOT / "migrations/002_evidence.sql")]
    # Match the owning migration filename without assuming an alternate schema.
    if not migrations[0][1].exists():
        matches = list((ROOT / "migrations").glob("001*.sql"))
        require(len(matches) == 1, "core_migration_source_missing")
        migrations[0] = (1, matches[0])
    actual = list(connection.execute("SELECT version,sha256 FROM schema_migrations ORDER BY version"))
    require([tuple(row) for row in actual] == [(version, sha(path.read_bytes())) for version, path in migrations],
            "core_migration_checksum")
    expected = sqlite3.connect(":memory:")
    try:
        expected.executescript(migrations[0][1].read_text())
        expected.executescript("CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,sha256 TEXT NOT NULL) STRICT;")
        expected.executescript(migrations[1][1].read_text())
        query = "SELECT name,type,tbl_name,sql FROM sqlite_master WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%' ORDER BY name"
        require([tuple(row) for row in connection.execute(query)] == list(expected.execute(query)),
                "core_schema_shape")
    finally:
        expected.close()


def integrity_check(connection):
    require([row[0] for row in connection.execute("PRAGMA integrity_check")] == ["ok"], "sqlite_integrity")
    require(not list(connection.execute("PRAGMA foreign_key_check")), "foreign_key_integrity")
    # sqlite3 backup includes a consistent view, with all FTS b-tree pages. Only RAM is written.
    snapshot = sqlite3.connect(":memory:")
    try:
        connection.backup(snapshot)
        for table in ("memory_fts", "evidence_fts"):
            snapshot.execute(f"INSERT INTO {table}({table}) VALUES('integrity-check')")
    finally:
        snapshot.close()


def field(value):
    return value.get("value") if value.get("state") == "value" else None


def stable_identity(namespace, kind, conversation_id, local_id=None):
    return sha(compact(["kouhai.canonical.identity.v1", namespace, "chatgpt", kind,
                        conversation_id, local_id]))


def projection(node):
    message = node["message"]["value"]
    parts = message["content"].get("value", [])
    joined = "\n".join(part["text"] for part in parts if part["kind"] == "text")
    require("\x00" not in joined, "nul_text_requires_review")
    return joined if joined.strip(WHITE_SPACE) else None


def preservation(message, text):
    content = message["content"]
    parts = content.get("value", [])
    kind = field(message.get("content_type", {"state": "missing"}))
    if (kind is not None and kind not in ("text", "multimodal_text", "thoughts", "reasoning_recap")) or content["state"] == "unknown" or any(item["kind"] == "unknown" for item in parts):
        return "unsupported"
    references = any(item["kind"] == "reference" for item in parts) or bool(message["attachments"].get("value", []))
    if references and text is not None:
        return "partial"
    if references or content["state"] != "value":
        return "metadata_reference_only"
    return "text_preserved" if text is not None else "fully_preserved"


def compare_record(connection, batch, record_index, record, canonical, raw, time_unit, counters):
    event_index, node_index = record["event_index"], record["node_index"]
    event = canonical["events"][event_index]
    node = event["nodes"][node_index]
    message = node["message"]["value"]
    source = canonical["source"]
    start, end = message["raw"]["byte_range"]
    source_cid, source_mid = field(event["external_id"]), field(message["external_id"])
    identity = stable_identity(source["namespace"], "message", source_cid, source_mid)
    conversation_id = stable_identity(source["namespace"], "conversation", source_cid)
    require(identity == message["identity"]["key"] == record["canonical_id"], "canonical_identity")
    require(conversation_id == event["identity"]["key"] == record["conversation_id"], "conversation_identity")
    require(sha(raw[start:end]) == message["version_sha256"] == record["version_sha"], "message_version_digest")
    require(content_digest(raw[start:end], message) == record["content_sha"], "message_content_digest")
    require(record["byte_range"] == [start, end], "message_source_range")
    expected_graph = {key: value for key, value in event.items() if key != "nodes"}
    expected_provenance = {"namespace": source["namespace"], "source_sha": source["sha256"],
                           "provenance": source["provenance"], "fidelity": source["fidelity"],
                           "coverage": source["coverage"], "authenticity": source["authenticity"],
                           "locator": message["raw"], "time_unit": time_unit}
    observation = connection.execute("SELECT * FROM evidence_observations WHERE batch_id=? AND record_index=?",
                                     (batch, record_index)).fetchone()
    require(observation is not None, "missing_core_observation")
    for key, expected in {"canonical_id": identity, "version_sha": record["version_sha"],
                          "event_index": event_index, "node_index": node_index,
                          "source_start": start, "source_end": end}.items():
        require(observation[key] == expected, "observation_mapping")
    for key, expected in [("canonical_json", node), ("provenance_json", expected_provenance),
                          ("graph_json", expected_graph)]:
        require(json.loads(observation[key]) == expected, "observation_source_mapping")
    row = connection.execute("SELECT * FROM evidence_messages WHERE canonical_id=?", (identity,)).fetchone()
    require(row is not None and row["content_sha"] == record["content_sha"], "missing_or_conflicting_core_message")
    text = projection(node)
    if row["first_batch"] == batch:
        for key, expected in {"conversation_id": conversation_id, "source_conversation_id": source_cid,
                              "source_node_id": node["mapping_key"], "source_message_id": source_mid,
                              "role": message["role"],
                              "available_text": text, "index_status": "indexed" if text is not None else "no_text"}.items():
            require(row[key] == expected, "message_metadata_mapping")
        require(json.loads(row["content_type"]) == message["content_type"], "content_type_field_mapping")
        require(row["restoration_status"] == preservation(message, text), "restoration_status_mapping")
        for key, expected in [("canonical_json", node), ("provenance_json", expected_provenance),
                              ("graph_json", expected_graph)]:
            require(json.loads(row[key]) == expected, "message_source_mapping")
    fts_rows = list(connection.execute("SELECT rowid,canonical_id,available_text FROM evidence_fts WHERE rowid=?", (row["row_id"],)))
    require([tuple(item) for item in fts_rows] == ([] if row["index_status"] == "no_text" else
            [(row["row_id"], identity, row["available_text"])]), "fts_record_mapping")
    counters["observations_verified"] += 1
    counters["content_digests_verified"] += 1
    # This independent payload digest also binds exact serialization of the projection.
    return {"canonical_id": identity, "content_sha": record["content_sha"],
            "version_sha": record["version_sha"], "conversation_id": conversation_id,
            "source_conversation_id": source_cid, "source_node_id": node["mapping_key"],
            "source_message_id": source_mid, "event_index": event_index, "node_index": node_index,
            "source_start": start, "source_end": end, "role": message["role"],
            "content_type": compact(message["content_type"]).decode(), "text": text,
            "canonical_json": compact(node).decode(),
            "provenance_json": json.dumps(expected_provenance, ensure_ascii=False, separators=(",", ":"), sort_keys=True),
            "graph_json": json.dumps(expected_graph, ensure_ascii=False, separators=(",", ":"), sort_keys=True),
            "restoration_status": preservation(message, text), "index_status": "indexed" if text is not None else "no_text"}


def verify(target, source_archive, output_dir):
    safe_path(target); safe_path(source_archive)
    require(target != source_archive, "source_and_core_must_differ")
    safe_path(output_dir)
    require(all(output_dir != root and root not in output_dir.parents for root in (target, source_archive)),
            "report_must_be_outside_verified_stores")
    require(output_dir.is_absolute() and not output_dir.exists(), "fresh_absolute_output_required")
    safe_path(output_dir.parent)
    output_dir.mkdir(mode=0o700)
    summary = {"schema_version": "kouhai.core.independent-verification.v1", "status": "FAIL",
               "network_used": False, "target": str(target), "source_archive": str(source_archive),
               "counts": {}, "private_content_in_report": False,
               "limitations": ["Supplied source bytes are verified; upstream authenticity/completeness is not inferred.",
                               "External assets are not fetched, restored or marked verified."]}
    handles, connections = [], []
    target_before = source_before = None
    try:
        for root in sorted((target, source_archive)):
            require(stat.S_IMODE(root.stat().st_mode) == 0o700, "storage_root_not_private")
            fd = os.open(root / "lock", os.O_RDONLY | os.O_NOFOLLOW)
            handles.append(fd)
            fcntl.flock(fd, fcntl.LOCK_SH | fcntl.LOCK_NB)
        target_before, source_before = fingerprint(target), fingerprint(source_archive)
        require(not list((target / "journal").iterdir()), "core_recovery_required")
        marker = json.loads(read(target / "storage.json", 4096))
        require(marker["storage_version"] == "kouhai.core.storage.v1" and marker["schema_version"] == 2,
                "core_storage_version")
        connection = readonly_database(target / "memory.sqlite"); connections.append(connection)
        source_db = readonly_database(source_archive / "index.sqlite"); connections.append(source_db)
        schema_check(connection); integrity_check(connection)
        require(not list(connection.execute("SELECT 1 FROM evidence_batches WHERE state!='committed' OR finalized!=1")),
                "core_unfinalized_batches")
        require(connection.execute("SELECT count(*) FROM evidence_messages m WHERE NOT EXISTS "
                                   "(SELECT 1 FROM evidence_observations o WHERE o.canonical_id=m.canonical_id "
                                   "AND o.batch_id=m.first_batch)").fetchone()[0] == 0,
                "first_batch_observation_missing")
        counters, expected_ids, expected_files = Counter(), set(), set()
        for source_row in source_db.execute("SELECT batch_id,source_sha,manifest_sha,plan,state,finalized FROM ci_batches ORDER BY batch_id"):
            batch = source_row["batch_id"]
            require(source_row["state"] == "committed" and source_row["finalized"] == 1, "source_batch_not_finalized")
            source_plan = json.loads(source_row["plan"])
            require(sha(source_row["plan"].encode()) == source_row["manifest_sha"], "source_plan_digest")
            core_row = connection.execute("SELECT * FROM evidence_batches WHERE batch_id=?", (batch,)).fetchone()
            require(core_row is not None and core_row["source_sha"] == source_row["source_sha"], "missing_core_batch")
            require(sha(core_row["plan_json"].encode()) == core_row["plan_sha"], "core_plan_digest")
            require(read(target / "manifests" / (batch + ".json")) == core_row["plan_json"].encode(), "core_manifest_database_mapping")
            core_plan = json.loads(core_row["plan_json"])
            require(core_plan["version"] == "kouhai.core.archive-plan.v1" and core_plan["batch_id"] == batch
                    and core_plan["source_sha"] == source_row["source_sha"]
                    and core_plan["source_manifest_sha"] == source_row["manifest_sha"] == core_row["manifest_sha"]
                    and core_row["archive_relpath"] == "archive/" + batch, "core_plan_source_mapping")
            artifact_hashes = {}
            for extension in ("raw", "canonical.json", "md", "manifest.json"):
                name = batch + "." + extension
                original = read(source_archive / "canonical-import" / name)
                copied = read(target / "archive" / name)
                require(copied == original, "archive_copy_changed")
                expected_digest = source_row["manifest_sha"] if extension == "manifest.json" else source_plan["files"][extension]
                require(sha(copied) == expected_digest, "source_artifact_digest")
                artifact_hashes[extension] = expected_digest
                expected_files.add(name); counters["artifact_files_verified"] += 1
            raw = read(target / "archive" / (batch + ".raw"), SOURCE_MAX)
            require(sha(raw) == source_row["source_sha"], "source_digest")
            canonical = json.loads(read(target / "archive" / (batch + ".canonical.json")))
            require(canonical["source"]["raw_utf8"].encode() == raw, "canonical_raw_copy")
            semantic_check(canonical, parse_number=NumberLexeme)
            counters["source_ranges_verified"] += source_range_check(canonical, raw)
            require(core_plan["artifacts"] == artifact_hashes, "core_plan_artifact_digests")
            projected_records = []
            for index, record in enumerate(source_plan["records"]):
                projected_records.append(compare_record(connection, batch, index, record, canonical, raw, source_plan["time_unit"], counters))
                expected_ids.add(record["canonical_id"])
            projection_bytes = json.dumps(projected_records, ensure_ascii=False, separators=(",", ":"), sort_keys=True).encode()
            require(sha(projection_bytes) == core_plan["projection_sha"], "core_projection_digest")
            expected_restoration = dict(Counter(record["restoration_status"] for record in projected_records))
            require(core_plan["counts"]["restoration"] == expected_restoration
                    and core_plan["counts"]["canonical_records"] == len(projected_records)
                    and core_plan["counts"]["indexable_records"] == sum(record["text"] is not None for record in projected_records),
                    "core_plan_projection_counts")
            require(connection.execute("SELECT count(*) FROM evidence_observations WHERE batch_id=?", (batch,)).fetchone()[0]
                    == len(source_plan["records"]), "extra_core_observation")
            counters["batches"] += 1
            counters["quarantined_entries"] += len(source_plan["entry_quarantine"])
            for event in canonical["events"]:
                if event["kind"] == "conversation_snapshot":
                    counters["conversations"] += 1
                    counters["nodes"] += len(event["nodes"])
                    counters["structural_nodes"] += sum(n["message"]["state"] != "value" for n in event["nodes"])
        require({row[0] for row in connection.execute("SELECT canonical_id FROM evidence_messages")} == expected_ids,
                "extra_or_missing_core_identity")
        require({p.name for p in (target / "archive").iterdir()} == expected_files, "unowned_archive_artifacts")
        require(len(list((target / "manifests").iterdir())) == counters["batches"], "unowned_core_manifests")
        counters["canonical_records"] = len(expected_ids)
        counters["fts_indexed_records"] = connection.execute("SELECT count(*) FROM evidence_fts").fetchone()[0]
        counters["non_indexable_records"] = connection.execute("SELECT count(*) FROM evidence_messages WHERE index_status='no_text'").fetchone()[0]
        require(counters["fts_indexed_records"] + counters["non_indexable_records"] == len(expected_ids), "index_accounting")
        require(connection.execute("SELECT count(DISTINCT canonical_id) FROM evidence_fts").fetchone()[0] == counters["fts_indexed_records"], "duplicate_fts_identity")
        counters["semantic_memories"] = connection.execute("SELECT count(*) FROM memories").fetchone()[0]
        counters["semantic_fts_entries"] = connection.execute("SELECT count(*) FROM memory_fts").fetchone()[0]
        summary["restoration_statuses"] = dict(connection.execute("SELECT restoration_status,count(*) FROM evidence_messages GROUP BY restoration_status"))
        summary["attempt_outcomes"] = dict(connection.execute("SELECT outcome,count(*) FROM evidence_attempts GROUP BY outcome"))
        summary["sqlite"] = {"integrity_check": "ok", "foreign_key_violations": 0,
                             "fts_integrity": "PASS (in-memory snapshot)", "schema_version": 2,
                             "independent_sqlite_version": sqlite3.sqlite_version}
        summary["counts"] = dict(counters)
        summary["status"] = "PASS"
    except Exception as error:
        summary["failure"] = str(error) if isinstance(error, Failure) else type(error).__name__
    finally:
        for connection in connections:
            connection.close()
        try:
            if target_before is not None:
                summary["target_unchanged"] = fingerprint(target) == target_before
                require(summary["target_unchanged"], "core_changed_during_verification")
            if source_before is not None:
                summary["source_archive_unchanged"] = fingerprint(source_archive) == source_before
                require(summary["source_archive_unchanged"], "source_archive_changed_during_verification")
        except Exception as error:
            summary["status"] = "FAIL"
            summary["preservation_failure"] = str(error) if isinstance(error, Failure) else type(error).__name__
        for fd in handles:
            os.close(fd)
    path = output_dir / "verification-summary.json"
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w") as stream:
        json.dump(summary, stream, indent=2); stream.write("\n")
    print(json.dumps({"status": summary["status"], "counts": summary["counts"], "failure": summary.get("failure"), "report": str(path)}))
    return 0 if summary["status"] == "PASS" else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", type=Path, required=True)
    parser.add_argument("--source-archive", type=Path, required=True)
    parser.add_argument("--output-dir", type=Path, required=True)
    args = parser.parse_args()
    try:
        return verify(args.target, args.source_archive, args.output_dir)
    except Exception as error:
        print(json.dumps({"status": "FAIL", "failure": str(error) if isinstance(error, Failure) else type(error).__name__}))
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
