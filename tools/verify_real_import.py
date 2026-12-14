"""Offline, read-only verification of one isolated canonical Archive and 13 source shards.

Reads conversations-000.json through conversations-012.json only. It never opens attachment
references, initializes/migrates a store, recovers a journal, writes a source, or emits chat
content. Canonical batches and attempt reports are processed one at a time. Output files
are create-new, mode 0600; use a fresh private --output-dir for each verification.
"""
from __future__ import annotations

import argparse
from collections import Counter
from dataclasses import dataclass
import fcntl
import gc
import hashlib
import json
import os
from pathlib import Path
import re
import sqlite3
import stat
import sys
from urllib.parse import quote

from jsonschema import Draft202012Validator, ValidationError
from check_canonical_schema import get_value, pointer, semantic_check


ROOT = Path(__file__).resolve().parents[1]
SOURCE_MAX = 64 * 1024 * 1024
ARTIFACT_MAX = 256 * 1024 * 1024
I64_MIN, I64_MAX = -(1 << 63), (1 << 63) - 1
SHA_PATTERN = re.compile(r"[0-9a-f]{64}\Z")
SOURCE_NAMES = tuple(f"conversations-{i:03}.json" for i in range(13))


class VerificationFailure(Exception):
    """Fixed, body-free diagnostic code only."""


def require(condition, code):
    if not condition:
        raise VerificationFailure(code)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def compact(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"), allow_nan=False).encode()


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, "duplicate_json_key")
        result[key] = value
    return result


@dataclass(frozen=True)
class NumberLexeme:
    text: str


def exact_json(data):
    return json.loads(data, parse_int=NumberLexeme, parse_float=NumberLexeme,
                      object_pairs_hook=unique_object,
                      parse_constant=lambda _: (_ for _ in ()).throw(VerificationFailure("invalid_json_number")))


def decimal_parts(lexeme):
    """Exact coefficient/exponent, with the same explicit i64 domain as number.rs.

    No float conversion or decimal context rounding. Oversized exponent spellings retain
    their source lexeme in the semantic tree instead of becoming numerical zero.
    """
    parts = re.split("[eE]", lexeme, maxsplit=1)
    mantissa, exponent_text = (parts[0], parts[1] if len(parts) == 2 else "0")
    exponent_digits = exponent_text.lstrip("+-").lstrip("0") or "0"
    if len(exponent_digits) > 19:
        return None
    exponent = int(exponent_digits) * (-1 if exponent_text.startswith("-") else 1)
    if not I64_MIN <= exponent <= I64_MAX:
        return None
    negative = mantissa.startswith("-")
    mantissa = mantissa.removeprefix("-")
    fractional = len(mantissa.split(".", 1)[1]) if "." in mantissa else 0
    digits = mantissa.replace(".", "").lstrip("0")
    if not digits:
        return "0", 0
    trimmed = digits.rstrip("0")
    exponent -= fractional
    if not I64_MIN <= exponent <= I64_MAX:
        return None
    exponent += len(digits) - len(trimmed)
    if not I64_MIN <= exponent <= I64_MAX:
        return None
    return ("-" if negative else "") + trimmed, exponent


def typed_tree(value):
    if value is None:
        return ["null"]
    if isinstance(value, bool):
        return ["bool", value]
    if isinstance(value, str):
        return ["string", value]
    if isinstance(value, NumberLexeme):
        parts = decimal_parts(value.text)
        return (["number", parts[0], str(parts[1])] if parts is not None
                else ["unsupported_number_lexeme", value.text])
    if isinstance(value, list):
        return ["array", [typed_tree(item) for item in value]]
    if isinstance(value, dict):
        return ["object", [[key, typed_tree(value[key])] for key in sorted(value)]]
    raise VerificationFailure("unexpected_semantic_value")


def compare_decimal(left, right):
    def sign(parts):
        return 0 if parts[0] == "0" else (-1 if parts[0].startswith("-") else 1)
    first, second = sign(left), sign(right)
    if first != second:
        return (first > second) - (first < second)
    if first == 0:
        return 0
    a, b = left[0].lstrip("-"), right[0].lstrip("-")
    size_a = min(I64_MAX, max(I64_MIN, len(a) + left[1]))
    size_b = min(I64_MAX, max(I64_MIN, len(b) + right[1]))
    if size_a != size_b:
        result = (size_a > size_b) - (size_a < size_b)
    else:
        width = max(len(a), len(b))
        a, b = a.ljust(width, "0"), b.ljust(width, "0")
        result = (a > b) - (a < b)
    return -result if first < 0 else result


MISSING = object()


def timestamp_check(original, canonical, unit):
    if original is MISSING:
        expected = {"state": "missing"}
    elif original is None:
        expected = {"state": "null"}
    elif isinstance(original, NumberLexeme):
        parts = decimal_parts(original.text)
        if parts is not None and unit == "milliseconds":
            parts = (parts[0], parts[1] - 3) if parts[1] - 3 >= I64_MIN else None
        if (parts is not None and compare_decimal(parts, decimal_parts("-62135596800")) >= 0
                and compare_decimal(parts, decimal_parts("253402300800")) < 0):
            lexeme = original.text if unit == "seconds" else parts[0] + "e" + str(parts[1])
            expected = {"state": "unix_seconds", "lexeme": lexeme}
        else:
            expected = None
    else:
        expected = None
    require(canonical == expected if expected is not None else canonical["state"] == "unknown",
            "timestamp_projection_mismatch")


def field_check(original, canonical, valid=lambda value: isinstance(value, str)):
    if original is MISSING:
        expected = {"state": "missing"}
    elif original is None:
        expected = {"state": "null"}
    elif valid(original):
        expected = {"state": "value", "value": original}
    else:
        expected = None
    require(canonical == expected if expected is not None else canonical["state"] == "unknown",
            "field_projection_mismatch")


def text_projection_check(message, raw):
    if message["content"]["state"] != "value":
        return
    for block in message["content"]["value"]:
        a, b = block["raw"]["byte_range"]
        original = exact_json(raw[a:b])
        if block["kind"] == "text":
            require(isinstance(original, str) and block["text"] == original, "text_projection_mismatch")
        elif block["kind"] == "reference":
            require(isinstance(original, dict), "reference_source_not_object")
            kinds = {"image_asset_pointer": "image", "audio_asset_pointer": "audio",
                     "video_asset_pointer": "video", "file_asset_pointer": "file"}
            require(kinds.get(original.get("content_type")) == block["reference_kind"], "reference_kind_mismatch")
            field_check(original.get("asset_pointer", MISSING), block["reference"])


def json_child(path, key):
    return path + "/" + key.replace("~", "~0").replace("/", "~1")


def require_pointer(locator, expected):
    require(locator["kind"] == "json" and locator["pointer"] == expected,
            "source_pointer_binding_mismatch")


def source_range_check(canonical, raw):
    """Index actual byte positions independently; equal values at other offsets do not count."""
    locators = []
    def collect(value):
        if isinstance(value, dict):
            if "byte_range" in value:
                require(value.get("kind") == "json", "non_json_canonical_locator")
                locators.append(value)
            for item in value.values():
                collect(item)
        elif isinstance(value, list):
            for item in value:
                collect(item)
    collect(canonical)
    needed = {locator["pointer"] for locator in locators}
    found = {}
    cursor = 0
    length = len(raw)
    def skip():
        nonlocal cursor
        while cursor < length and raw[cursor] in b" \t\r\n":
            cursor += 1
    def string_end():
        nonlocal cursor
        require(cursor < length and raw[cursor] == 34, "invalid_source_json")
        cursor += 1
        while cursor < length:
            byte = raw[cursor]
            cursor += 1
            if byte == 34:
                return
            if byte == 92:
                cursor += 1
        raise VerificationFailure("invalid_source_json")
    def scan(path):
        nonlocal cursor
        skip()
        require(cursor < length, "invalid_source_json")
        start = cursor
        opening = raw[cursor]
        if opening == 34:
            string_end()
        elif opening in (123, 91):
            cursor += 1
            skip()
            closing = 125 if opening == 123 else 93
            keys = set()
            index = 0
            if cursor < length and raw[cursor] != closing:
                while True:
                    if opening == 123:
                        key_start = cursor
                        string_end()
                        key = json.loads(raw[key_start:cursor])
                        require(key not in keys, "duplicate_json_key")
                        keys.add(key)
                        skip()
                        require(cursor < length and raw[cursor] == 58, "invalid_source_json")
                        cursor += 1
                    else:
                        key = str(index)
                        index += 1
                    scan(json_child(path, key))
                    skip()
                    require(cursor < length, "invalid_source_json")
                    if raw[cursor] == closing:
                        break
                    require(raw[cursor] == 44, "invalid_source_json")
                    cursor += 1
                    skip()
            require(cursor < length and raw[cursor] == closing, "invalid_source_json")
            cursor += 1
        else:
            while cursor < length and raw[cursor] not in b",]} \t\r\n":
                cursor += 1
            require(cursor > start, "invalid_source_json")
        if path in needed:
            found[path] = [start, cursor]
    scan("")
    skip()
    require(cursor == length, "invalid_source_json")
    for locator in locators:
        require(found.get(locator["pointer"]) == locator["byte_range"], "exact_source_range_mismatch")
    return len(locators)


def content_projection_check(original_message, message, message_pointer):
    """Require the complete supported projection, not just validity of emitted subsets."""
    source = original_message.get("content", MISSING)
    content = message["content"]
    base = json_child(message_pointer, "content")
    def state(expected, raw_pointer=None):
        require(content["state"] == expected, "content_projection_state_mismatch")
        if raw_pointer is not None:
            require_pointer(content["raw"], raw_pointer)
    if source is MISSING:
        state("missing")
        return
    if source is None:
        state("null")
        return
    if not isinstance(source, dict):
        state("unknown", base)
        return
    kind = source.get("content_type")
    expected = []
    if kind == "reasoning_recap":
        valid = set(source) == {"content_type", "content"} and isinstance(source.get("content"), str)
        if valid:
            expected = [("text", source["content"], json_child(base, "content"))]
    elif kind == "thoughts":
        thoughts = source.get("thoughts")
        valid = (set(source) == {"content_type", "source_analysis_msg_id", "thoughts"}
                 and isinstance(source.get("source_analysis_msg_id"), str) and isinstance(thoughts, list)
                 and all(isinstance(item, dict) and set(item) == {"content", "summary", "chunks", "finished"}
                         and isinstance(item["content"], str) and isinstance(item["summary"], str)
                         and isinstance(item["finished"], bool) and isinstance(item["chunks"], list)
                         and all(isinstance(chunk, str) for chunk in item["chunks"]) for item in thoughts))
        if valid:
            expected = [("text", item["content"], base + f"/thoughts/{index}/content")
                        for index, item in enumerate(thoughts)]
    else:
        parts = source.get("parts", MISSING)
        base += "/parts"
        if parts is MISSING:
            state("missing")
            return
        if parts is None:
            state("null")
            return
        valid = kind in ("text", "multimodal_text") and isinstance(parts, list)
        if valid:
            references = {"image_asset_pointer", "audio_asset_pointer", "video_asset_pointer", "file_asset_pointer"}
            expected = [("text" if isinstance(part, str) else "reference"
                         if isinstance(part, dict) and isinstance(part.get("content_type"), str)
                         and part["content_type"] in references else "unknown",
                         part, base + f"/{index}") for index, part in enumerate(parts)]
    if not valid:
        state("unknown", base)
        return
    state("value")
    blocks = content["value"]
    require(len(blocks) == len(expected), "content_projection_coverage_mismatch")
    for block, (block_kind, original, path) in zip(blocks, expected):
        require(block["kind"] == block_kind, "content_projection_kind_mismatch")
        require_pointer(block["raw"], path)
        if block_kind == "text":
            require(block["text"] == original, "text_projection_mismatch")


def content_digest(message_bytes, canonical_message):
    """Independent Python implementation of kouhai.canonical.content.v1."""
    message = exact_json(message_bytes)
    require(isinstance(message, dict), "message_source_not_object")
    message.pop("id", None)
    metadata = message.get("metadata")
    if isinstance(metadata, dict):
        for name in ("request_id", "client_request_id"):
            if isinstance(metadata.get(name), str):
                metadata.pop(name)
        if isinstance(metadata.get("export_timestamp"), NumberLexeme):
            metadata.pop("export_timestamp")
        if not metadata:
            message.pop("metadata")
    times = []
    for name in ("create_time", "update_time"):
        canonical_time = canonical_message[name]
        if canonical_time["state"] == "unix_seconds":
            require(isinstance(message.get(name), NumberLexeme), "timestamp_source_not_number")
            parts = decimal_parts(canonical_time["lexeme"])
            require(parts is not None, "unsupported_timestamp_exponent")
            message.pop(name)
            times.append([name, parts[0], str(parts[1])])
    return sha(compact(["kouhai.canonical.content.v1", typed_tree(message), times]))


def absolute_no_symlink(path):
    path = Path(os.path.abspath(path))
    cursor = Path(path.anchor)
    for component in path.parts[1:]:
        cursor /= component
        require(not stat.S_ISLNK(cursor.lstat().st_mode), "symlink_path_rejected")
    return path


def read_file(path, limit):
    path = absolute_no_symlink(path)
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as handle:
        metadata = os.fstat(handle.fileno())
        require(stat.S_ISREG(metadata.st_mode), "input_not_regular")
        require(metadata.st_size <= limit, "verification_input_limit")
        data = handle.read(limit + 1)
        require(len(data) <= limit, "verification_input_limit")
        return data


def file_fingerprint(path):
    path = absolute_no_symlink(path)
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as handle:
        metadata = os.fstat(handle.fileno())
        require(stat.S_ISREG(metadata.st_mode), "input_not_regular")
        digest = hashlib.sha256()
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    after = path.stat()
    require((metadata.st_ino, metadata.st_size, metadata.st_mtime_ns, metadata.st_mode)
            == (after.st_ino, after.st_size, after.st_mtime_ns, after.st_mode), "file_changed_during_read")
    return {"sha256": digest.hexdigest(), "bytes": metadata.st_size,
            "mode": stat.S_IMODE(metadata.st_mode), "inode": metadata.st_ino,
            "mtime_ns": metadata.st_mtime_ns}


def tree_fingerprint(root):
    result = {}
    for parent, directories, files in os.walk(root, followlinks=False):
        for name in sorted(directories + files):
            path = Path(parent) / name
            metadata = path.lstat()
            require(not stat.S_ISLNK(metadata.st_mode), "target_symlink_rejected")
            key = str(path.relative_to(root))
            if stat.S_ISDIR(metadata.st_mode):
                result[key] = {"kind": "directory", "mode": stat.S_IMODE(metadata.st_mode),
                               "inode": metadata.st_ino, "mtime_ns": metadata.st_mtime_ns}
            else:
                result[key] = {"kind": "file", **file_fingerprint(path)}
    return result


def source_inventory(source_dir):
    result = []
    for name in SOURCE_NAMES:
        path = source_dir / name
        before = file_fingerprint(path)
        raw = read_file(path, SOURCE_MAX)
        require(sha(raw) == before["sha256"], "source_changed_during_read")
        source = json.loads(raw, object_pairs_hook=unique_object)
        require(isinstance(source, list), "source_not_conversation_array")
        nodes = messages = empty = 0
        for entry in source:
            require(isinstance(entry, dict), "source_entry_not_object")
            if not entry:
                empty += 1
            else:
                require(isinstance(entry.get("mapping"), dict), "source_mapping_not_object")
                nodes += len(entry["mapping"])
                messages += sum(isinstance(node.get("message"), dict)
                                for node in entry["mapping"].values() if isinstance(node, dict))
        result.append({"name": name, **before, "entries": len(source),
                       "conversations": len(source) - empty, "empty_entries": empty,
                       "nodes": nodes, "messages": messages})
        del source, raw
    require(len({entry["sha256"] for entry in result}) == len(result), "duplicate_source_file_digest")
    return result


def graph_check(event):
    nodes = {node["mapping_key"]: node for node in event["nodes"]}
    require(len(nodes) == len(event["nodes"]), "duplicate_mapping_key")
    children = {key: [] for key in nodes}
    roots = []
    for key, node in nodes.items():
        if node["parent"]["state"] == "null":
            roots.append(key)
        else:
            parent = get_value(node["parent"])
            require(parent in nodes, "dangling_or_unknown_parent")
            children[parent].append(key)
    missing = explicit = 0
    for key, node in nodes.items():
        if node["children"]["state"] == "missing":
            missing += 1
        else:
            declared = get_value(node["children"])
            require(isinstance(declared, list), "unknown_children")
            require(len(declared) == len(set(declared)), "duplicate_children")
            require(set(declared) == set(children[key]), "parent_children_mismatch")
            explicit += 1
    # Each parent chain is checked once, rather than once per descendant.
    complete = set()
    for key in nodes:
        active = set()
        cursor = key
        while cursor is not None and cursor not in complete:
            require(cursor not in active, "parent_cycle")
            active.add(cursor)
            cursor = get_value(nodes[cursor]["parent"])
        complete.update(active)
    return {"parent_edges": sum(len(value) for value in children.values()),
            "branch_nodes": sum(len(value) > 1 for value in children.values()),
            "missing_children_nodes": missing, "explicit_children_nodes": explicit,
            "roots": len(roots), "unresolved_active_paths": int(event["active_path"]["status"] != "resolved")}


def markdown_digest(canonical):
    output = hashlib.sha256()
    def emit(text):
        output.update(text.encode())
    emit("---\nschema_version: kouhai.bridge.canonical-archive.v1\nsource_sha256: "
         + canonical["source"]["sha256"]
         + "\nstatus: unreviewed_evidence\n---\n\n# Imported conversation evidence\n")
    for event in canonical["events"]:
        for node in event["nodes"]:
            message = get_value(node["message"])
            if message is None:
                continue
            emit("\n## Message " + message["identity"].get("key", "") + "\n\n")
            blocks = get_value(message["content"])
            if blocks is None:
                emit("[Opaque content retained with source locator in canonical snapshot]\n")
                continue
            for block in blocks:
                if block["kind"] != "text":
                    emit("[Non-text evidence retained in canonical snapshot]\n")
                    continue
                pieces = block["text"].split("\n")
                for line in pieces[:-1]:
                    emit("> " + line.removesuffix("\r") + "\n")
                if pieces[-1]:
                    emit("> " + pieces[-1] + "\n")
    return output.hexdigest()


def verify_batch(connection, target, row, sources_by_sha):
    batch, source_sha, manifest_sha, encoded, state, finalized, recovered = row
    require(bool(SHA_PATTERN.fullmatch(batch)), "invalid_batch_id")
    require(state == "committed" and finalized == 1, "batch_not_committed_finalized")
    require(source_sha in sources_by_sha, "batch_source_not_in_requested_corpus")
    require(sha(encoded.encode()) == manifest_sha, "sqlite_plan_digest_mismatch")
    plan = json.loads(encoded, object_pairs_hook=unique_object)
    require(plan["schema_version"] == "kouhai.bridge.import-plan.v2", "unsupported_plan_version")
    require(plan["importer_version"] == "kouhai.bridge.importer.b7.v2", "unsupported_importer_version")
    require(plan["batch_id"] == batch and plan["source_sha"] == source_sha, "plan_identity_mismatch")
    require(plan["canonical_schema_version"] in ("kouhai.canonical.v1", "kouhai.canonical.v2"), "unsupported_canonical_version")
    require(plan["time_unit"] in ("seconds", "milliseconds"), "unsupported_time_unit")
    require(plan["validation"]["fatal_count"] == plan["validation"]["error_count"] == 0, "committed_validation_failed")
    files = plan["files"]
    require(set(files) == {"raw", "canonical.json", "md"}, "unexpected_manifest_files")
    directory = target / "canonical-import"
    require(read_file(directory / f"{batch}.manifest.json", ARTIFACT_MAX) == encoded.encode(), "manifest_sqlite_mismatch")
    for extension, digest in files.items():
        require(bool(SHA_PATTERN.fullmatch(digest)), "invalid_artifact_digest")
        require(file_fingerprint(directory / f"{batch}.{extension}")["sha256"] == digest, "artifact_digest_mismatch")
    raw = read_file(directory / f"{batch}.raw", SOURCE_MAX)
    require(sha(raw) == source_sha, "retained_raw_source_mismatch")
    canonical = json.loads(read_file(directory / f"{batch}.canonical.json", ARTIFACT_MAX))
    require(canonical["schema_version"] == plan["canonical_schema_version"], "plan_canonical_version_mismatch")
    semantic_check(canonical, parse_number=NumberLexeme)
    expected_version = "kouhai.canonical.v1" if len(raw) <= 2 * 1024 * 1024 else "kouhai.canonical.v2"
    require(canonical["schema_version"] == expected_version, "source_capacity_version_mismatch")
    source_ranges_verified = source_range_check(canonical, raw)
    source = canonical["source"]
    require(source["raw_utf8"].encode() == raw, "canonical_raw_mismatch")
    require(source["fidelity"] == "verbatim_record" and source["authenticity"] == "unverified", "source_trust_changed")
    scope = connection.execute("SELECT value FROM metadata WHERE key='canonical_execution_scope'").fetchone()[0]
    if scope == "isolated_real":
        require(source["provenance"] == "claimed_original_export" and source["coverage"] == "partial"
                and plan["config"]["isolated_real"], "real_provenance_mismatch")
    else:
        require(scope == "synthetic" and source["provenance"] == "synthetic"
                and source["coverage"] == "synthetic" and not plan["config"]["isolated_real"], "synthetic_provenance_mismatch")
    expected_batch = sha(compact(["kouhai.bridge.batch.v2", source["namespace"], source_sha,
                                 source["provenance"], source["fidelity"], plan["time_unit"],
                                 plan["importer_version"], plan["config"]["quarantine_empty_entries"]]))
    require(batch == expected_batch, "batch_identity_digest_mismatch")
    limits = plan["config"]["limits"]
    require(0 < limits["max_bytes"] <= SOURCE_MAX and len(raw) <= limits["max_bytes"]
            and 0 < limits["max_conversations"] <= 4096 and 0 < limits["max_nodes"] <= 65536,
            "invalid_recorded_import_limits")
    require(len(canonical["events"]) <= limits["max_conversations"], "conversation_bound_exceeded")
    require(markdown_digest(canonical) == files["md"], "markdown_projection_mismatch")
    expected_records = set()
    counters = Counter()
    counters["canonical_v1_batches" if expected_version == "kouhai.canonical.v1" else "canonical_v2_batches"] = 1
    empty_entries = {}
    for event_index, event in enumerate(canonical["events"]):
        a, b = event["raw"]["byte_range"]
        original_event = exact_json(raw[a:b])
        require(event["raw"]["pointer"] == f"/{event_index}", "event_source_index_mismatch")
        if event["kind"] == "opaque_document":
            require(original_event == {} and not event["nodes"] and event["identity"]["state"] == "unresolved",
                    "unapproved_opaque_entry")
            empty_entries[event_index] = (a, b)
            continue
        require(event["kind"] == "conversation_snapshot", "unexpected_event_kind")
        for name in ("id", "title", "current_node"):
            field_check(original_event.get(name, MISSING), event["external_id" if name == "id" else name])
        for name in ("create_time", "update_time"):
            timestamp_check(original_event.get(name, MISSING), event[name], plan["time_unit"])
        require(set(original_event["mapping"]) == {node["mapping_key"] for node in event["nodes"]}, "source_nodes_lost")
        counters["conversations"] += 1
        counters["nodes"] += len(event["nodes"])
        counters.update(graph_check(event))
        for node_index, node in enumerate(event["nodes"]):
            original_node = original_event["mapping"][node["mapping_key"]]
            node_pointer = json_child(f"/{event_index}/mapping", node["mapping_key"])
            require_pointer(node["raw"], node_pointer)
            for name in ("id", "parent"):
                field_check(original_node.get(name, MISSING), node["embedded_id" if name == "id" else name])
            field_check(original_node.get("children", MISSING), node["children"],
                        lambda value: isinstance(value, list) and all(isinstance(item, str) for item in value))
            require(isinstance(original_node.get("message"), dict) == (node["message"]["state"] == "value"),
                    "message_projection_lost")
            if node["message"]["state"] == "value":
                expected_records.add((event_index, node_index))
                original_message = original_node["message"]
                canonical_message = node["message"]["value"]
                message_pointer = node_pointer + "/message"
                require_pointer(canonical_message["raw"], message_pointer)
                start, end = canonical_message["raw"]["byte_range"]
                require(exact_json(raw[start:end]) == original_message, "message_source_binding_mismatch")
                for name in ("id", "recipient"):
                    field_check(original_message.get(name, MISSING), canonical_message["external_id" if name == "id" else name])
                author = original_message.get("author")
                for name in ("role", "name"):
                    field_check(author.get(name, MISSING) if isinstance(author, dict) else MISSING,
                                canonical_message["original_role" if name == "role" else "author_name"])
                content = original_message.get("content")
                field_check(content.get("content_type", MISSING) if isinstance(content, dict) else MISSING,
                            canonical_message["content_type"])
                for name in ("create_time", "update_time"):
                    timestamp_check(original_message.get(name, MISSING), canonical_message[name], plan["time_unit"])
                text_projection_check(canonical_message, raw)
                content_projection_check(original_message, canonical_message, message_pointer)
    require(counters["nodes"] <= limits["max_nodes"], "node_bound_exceeded")
    require(len(plan["records"]) == len(expected_records), "plan_record_count_mismatch")
    require(len(plan["entry_quarantine"]) == len(empty_entries), "entry_quarantine_count_mismatch")
    require(not empty_entries or plan["config"]["quarantine_empty_entries"], "entry_quarantine_not_authorized")
    observed = set()
    for index, record in enumerate(plan["records"]):
        position = (record["event_index"], record["node_index"])
        require(position in expected_records and position not in observed, "duplicate_or_missing_record_position")
        observed.add(position)
        event = canonical["events"][position[0]]
        message = event["nodes"][position[1]]["message"]["value"]
        a, b = message["raw"]["byte_range"]
        require(record["canonical_id"] == message["identity"]["key"]
                and record["conversation_id"] == event["identity"]["key"]
                and record["byte_range"] == [a, b]
                and record["version_sha"] == message["version_sha256"] == sha(raw[a:b]), "record_provenance_mismatch")
        require(content_digest(raw[a:b], message) == record["content_sha"], "independent_content_digest_mismatch")
        db_record = connection.execute("SELECT content_sha,first_batch FROM ci_records WHERE canonical_id=?",
                                       (record["canonical_id"],)).fetchone()
        require(db_record is not None and db_record[0] == record["content_sha"], "record_sqlite_content_mismatch")
        db_observation = connection.execute(
            "SELECT canonical_id,conversation_id,event_index,node_index,version_sha,source_start,source_end "
            "FROM ci_observations WHERE batch_id=? AND record_index=?", (batch, index)).fetchone()
        require(db_observation == (record["canonical_id"], record["conversation_id"], *position,
                                   record["version_sha"], a, b), "observation_provenance_mismatch")
    require(connection.execute("SELECT count(*) FROM ci_observations WHERE batch_id=?", (batch,)).fetchone()[0]
            == len(observed), "extra_sqlite_observations")
    seen_empty = set()
    for entry in plan["entry_quarantine"]:
        index = entry["event_index"]
        require(index in empty_entries and index not in seen_empty, "quarantine_position_mismatch")
        seen_empty.add(index)
        a, b = empty_entries[index]
        require(entry["raw"] == canonical["events"][index]["raw"]
                and entry["source_sha256"] == source_sha and entry["entry_sha256"] == sha(raw[a:b])
                and entry["reason"] == "empty_conversation_entry", "quarantine_source_mismatch")
        db_entry = connection.execute(
            "SELECT source_sha,source_start,source_end,entry_sha,reason,raw FROM ci_entry_quarantine "
            "WHERE batch_id=? AND event_index=?", (batch, index)).fetchone()
        require(db_entry == (source_sha, a, b, entry["entry_sha256"], entry["reason"], raw[a:b]), "quarantine_sqlite_mismatch")
    require(connection.execute("SELECT count(*) FROM ci_entry_quarantine WHERE batch_id=?", (batch,)).fetchone()[0]
            == len(seen_empty), "extra_sqlite_entry_quarantine")
    counters.update(messages=len(observed), entries=len(canonical["events"]), quarantined_entries=len(seen_empty),
                    content_digests_verified=len(observed), artifact_files_verified=4,
                    source_ranges_verified=source_ranges_verified)
    source_counts = sources_by_sha[source_sha]
    for key in ("entries", "conversations", "nodes", "messages"):
        require(counters[key] == source_counts[key], "source_count_mismatch")
    require(counters["quarantined_entries"] == source_counts["empty_entries"], "source_empty_count_mismatch")
    return {"batch_id": batch, "source_sha256": source_sha, "source_name": source_counts["name"],
            "manifest_sha256": manifest_sha, "status": "PASS", "finalized": finalized,
            "recovered": recovered, "provenance": source["provenance"],
            "canonical_schema_version": canonical["schema_version"], "counts": dict(counters)}


def quote_identifier(name):
    return '"' + name.replace('"', '""') + '"'


def verify_database_metadata(connection, target):
    require(connection.execute("PRAGMA integrity_check").fetchall() == [("ok",)], "sqlite_integrity_failed")
    require(connection.execute("PRAGMA foreign_key_check").fetchall() == [], "sqlite_foreign_key_failed")
    require(connection.execute("PRAGMA user_version").fetchone()[0] == 4, "archive_user_version_mismatch")
    marker = json.loads(read_file(target / "marker.json", 4096))
    require(marker["schema"] == "kouhai.bridge.store.v1", "archive_marker_version_mismatch")
    metadata = dict(connection.execute("SELECT key,value FROM metadata"))
    require(metadata["store_id"] == marker["store_id"], "archive_store_identity_mismatch")
    require(metadata["canonical_store_version"] == "kouhai.bridge.canonical-store.v2", "canonical_store_version_mismatch")
    require(metadata["canonical_schema_sha"] == sha((ROOT / "crates/kouhai-bridge/src/canonical_import_schema.sql").read_bytes()),
            "canonical_store_schema_hash_mismatch")
    require(metadata["schema_sha"] == sha((ROOT / "crates/kouhai-bridge/src/archive_schema.sql").read_bytes()),
            "archive_schema_hash_mismatch")
    ci_tables = {"ci_batches", "ci_records", "ci_observations", "ci_attempts", "ci_quarantine", "ci_entry_quarantine"}
    legacy = {}
    fts_tables = []
    for name, sql in connection.execute("SELECT name,sql FROM sqlite_master WHERE type='table' ORDER BY name"):
        if name.startswith("sqlite_") or name == "metadata" or name in ci_tables:
            continue
        count = connection.execute(f"SELECT count(*) FROM {quote_identifier(name)}").fetchone()[0]
        legacy[name] = count
        require(count == 0, "legacy_or_core_projection_present")
        if sql and re.search(r"\busing\s+fts[345]\b", sql, re.IGNORECASE):
            fts_tables.append(name)
    require(not list((target / "objects").iterdir()) and not list((target / "tombstones").iterdir()),
            "legacy_archive_objects_present")
    return {"integrity_check": "ok", "foreign_key_violations": 0, "user_version": 4,
            "execution_scope": metadata["canonical_execution_scope"], "legacy_table_counts": legacy,
            "fts_tables": fts_tables, "fts_projection_status": "NO_PROJECTIONS",
            "core_database_status": "NOT_CREATED_BY_CANONICAL_IMPORT"}


def new_output(path):
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    return os.fdopen(fd, "w")


def run(target, source_dir, output_dir):
    target = absolute_no_symlink(target)
    source_dir = absolute_no_symlink(source_dir)
    output_dir = Path(os.path.abspath(output_dir))
    require(not output_dir.is_relative_to(target) and not output_dir.is_relative_to(source_dir),
            "output_must_be_outside_inputs")
    if not output_dir.exists():
        absolute_no_symlink(output_dir.parent)
        output_dir.mkdir(mode=0o700)
    absolute_no_symlink(output_dir)
    require(stat.S_IMODE(output_dir.stat().st_mode) == 0o700, "output_directory_not_private")
    summary_path = output_dir / "verification-summary.json"
    batches_path = output_dir / "verification-batches.jsonl"
    require(not summary_path.exists() and not batches_path.exists(), "output_already_exists")
    summary = {"schema_version": "kouhai.real-import.independent-verification.v1", "status": "FAIL",
               "network_used": False, "source_file_count": 13,
               "content_digest_algorithm": "independent Python kouhai.canonical.content.v1",
               "target": str(target), "source_directory": str(source_dir), "counts": {},
               "commands": [sys.argv], "limitations": [
                   "Does not verify the authenticity or completeness of the upstream ChatGPT export.",
                   "Does not dereference attachments or cross-message references.",
                   "Archive acceptance does not create or authorize Memory Core facts or retrieval projections."]}
    target_before = None
    sources = None
    connection = None
    lock_fd = None
    stage = "preflight"
    try:
        require({path.name for path in target.iterdir()} <= {
            "marker.json", "lock", "index.sqlite", "index.sqlite-journal", "index.sqlite-wal",
            "index.sqlite-shm", "objects", "tombstones", "canonical-import"}, "unexpected_archive_entry")
        lock_path = absolute_no_symlink(target / "lock")
        lock_fd = os.open(lock_path, os.O_RDONLY | os.O_NOFOLLOW)
        fcntl.flock(lock_fd, fcntl.LOCK_SH | fcntl.LOCK_NB)
        for name in ("index.sqlite-journal", "index.sqlite-wal", "index.sqlite-shm"):
            path = target / name
            require(not path.exists() or path.stat().st_size == 0, "recovery_or_wal_state_present")
        target_before = tree_fingerprint(target)
        stage = "source_inventory"
        sources = source_inventory(source_dir)
        summary["sources"] = sources
        sources_by_sha = {entry["sha256"]: entry for entry in sources}
        database = absolute_no_symlink(target / "index.sqlite")
        connection = sqlite3.connect("file:" + quote(str(database), safe="/") + "?mode=ro&immutable=1", uri=True)
        connection.execute("PRAGMA query_only=ON")
        connection.execute("PRAGMA trusted_schema=OFF")
        stage = "sqlite_metadata"
        summary["sqlite"] = verify_database_metadata(connection, target)
        stage = "batches"
        seen_sources = set()
        verified_batches = {}
        totals = Counter()
        expected_files = set()
        with new_output(batches_path) as output:
            for row in connection.execute(
                    "SELECT batch_id,source_sha,manifest_sha,plan,state,finalized,recovered FROM ci_batches ORDER BY batch_id"):
                require(row[1] not in seen_sources, "source_committed_more_than_once")
                batch = verify_batch(connection, target, row, sources_by_sha)
                seen_sources.add(row[1])
                verified_batches[row[0]] = batch
                expected_files.update(row[0] + "." + ext for ext in ("raw", "canonical.json", "md", "manifest.json"))
                totals.update(batch["counts"])
                totals["batches"] += 1
                output.write(json.dumps(batch, separators=(",", ":")) + "\n")
                output.flush()
                # semantic_check's recursive locator walker can form a closure cycle.
                # Release its per-batch raw source before loading the next batch.
                gc.collect()
        require(seen_sources == set(sources_by_sha), "requested_source_not_committed")
        require({path.name for path in (target / "canonical-import").iterdir()} == expected_files, "unowned_import_artifacts")
        stage = "global_indices"
        records = connection.execute("SELECT count(*) FROM ci_records").fetchone()[0]
        observations = connection.execute("SELECT count(*) FROM ci_observations").fetchone()[0]
        quarantine = connection.execute("SELECT count(*) FROM ci_entry_quarantine").fetchone()[0]
        dangling = connection.execute(
            "SELECT count(*) FROM ci_records r WHERE NOT EXISTS(SELECT 1 FROM ci_observations o "
            "WHERE o.canonical_id=r.canonical_id AND o.batch_id=r.first_batch)").fetchone()[0]
        require(observations == totals["messages"] and quarantine == totals["quarantined_entries"]
                and dangling == 0, "global_index_mismatch")
        require(connection.execute("SELECT count(*) FROM ci_quarantine").fetchone()[0] == 0, "whole_batch_quarantine_present")
        totals["canonical_records"] = records
        totals["observations"] = observations
        summary["counts"] = dict(totals)
        stage = "attempt_history"
        report_validator = Draft202012Validator(json.loads((ROOT / "schemas/bridge-import-report-v2.schema.json").read_text()))
        statuses = Counter()
        no_op_sources = set()
        for attempt_id, batch_id, status, encoded in connection.execute(
                "SELECT attempt_id,batch_id,status,report FROM ci_attempts ORDER BY rowid"):
            report = json.loads(encoded)
            report_validator.validate(report)
            require(report["attempt_id"] == attempt_id and report["batch_id"] == batch_id
                    and report["final_status"] == status, "attempt_report_mapping_mismatch")
            require(status in ("committed", "no_op", "recovered"), "unsuccessful_persistent_attempt")
            if status in ("committed", "no_op"):
                verified = verified_batches.get(batch_id)
                require(verified is not None and report["integrity"]["source_sha256"] == verified["source_sha256"],
                        "attempt_source_batch_mismatch")
                require(report["canonical_schema_version"] == verified["canonical_schema_version"]
                        and report["source_provenance"] == verified["provenance"],
                        "attempt_contract_batch_mismatch")
                require(report["counts"]["canonical_records_produced"] == verified["counts"]["messages"]
                        and report["validation"]["fatal_count"] == report["validation"]["error_count"] == 0,
                        "successful_attempt_validation_mismatch")
            statuses[status] += 1
            if status == "no_op":
                require(report["previously_committed_batch"], "no_op_without_committed_batch")
                require(report["counts"]["new_records"] == report["counts"]["committed_records"] == 0
                        and report["counts"]["conflicts"] == 0
                        and report["counts"]["unchanged_records"] == report["counts"]["canonical_records_produced"],
                        "no_op_counts_mismatch")
                no_op_sources.add(report["integrity"]["source_sha256"])
        summary["attempt_statuses"] = dict(statuses)
        summary["repeat_import"] = {"all_sources_have_no_op": no_op_sources == seen_sources,
                                    "sources_with_no_op": len(no_op_sources)}
        require(no_op_sources == seen_sources, "repeat_import_not_verified_for_all_sources")
        stage = "preservation"
        summary["status"] = "PASS"
    except Exception as error:
        summary["failure"] = {"stage": stage, "code": str(error) if isinstance(error, VerificationFailure)
                              else type(error).__name__}
        if isinstance(error, ValidationError):
            # Field/schema paths and validator names locate a contract mismatch without
            # exposing the instance or jsonschema's message, either of which may contain text.
            summary["failure"]["absolute_path"] = list(error.absolute_path)
            summary["failure"]["absolute_schema_path"] = list(error.absolute_schema_path)
            summary["failure"]["validator"] = error.validator
    finally:
        if connection is not None:
            connection.close()
        try:
            if target_before is not None:
                unchanged = tree_fingerprint(target) == target_before
                summary["target_unchanged"] = unchanged
                require(unchanged, "target_changed_during_verification")
            if sources is not None:
                unchanged = all(file_fingerprint(source_dir / entry["name"])
                                == {key: entry[key] for key in ("sha256", "bytes", "mode", "inode", "mtime_ns")}
                                for entry in sources)
                summary["sources_unchanged"] = unchanged
                require(unchanged, "source_changed_during_verification")
        except Exception as error:
            summary["status"] = "FAIL"
            summary["preservation_failure"] = str(error) if isinstance(error, VerificationFailure) else type(error).__name__
        if lock_fd is not None:
            os.close(lock_fd)
    with new_output(summary_path) as output:
        json.dump(summary, output, ensure_ascii=False, indent=2)
        output.write("\n")
    print(json.dumps({"status": summary["status"], "counts": summary["counts"],
                      "report": str(summary_path), "failure": summary.get("failure")}, separators=(",", ":")))
    return 0 if summary["status"] == "PASS" else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", type=Path, required=True)
    parser.add_argument("--source-dir", type=Path, required=True)
    parser.add_argument("--output-dir", type=Path, required=True)
    args = parser.parse_args()
    try:
        return run(args.target, args.source_dir, args.output_dir)
    except Exception as error:
        print(json.dumps({"status": "FAIL", "failure": str(error) if isinstance(error, VerificationFailure)
                          else type(error).__name__}, separators=(",", ":")))
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
