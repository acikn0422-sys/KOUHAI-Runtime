"""Synthetic-only cross-checks of the independent real-import verifier against Rust plans."""
import argparse
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile

from verify_real_import import (ROOT, VerificationFailure, compact, content_digest, decimal_parts,
                                run, sha, source_range_check, text_projection_check)


def main(binary, output):
    commands = []
    evidence = {"synthetic_only": True, "fixture_sources": [], "numeric_cases": [], "negative_checks": []}
    output.mkdir(mode=0o700, exist_ok=False)
    with tempfile.TemporaryDirectory(prefix="kouhai-independent-verifier-") as temporary:
        root = Path(temporary).resolve()
        root.chmod(0o700)
        sources = root / "sources"
        sources.mkdir(mode=0o700)
        target = root / "archive"
        def call(arguments, expected=0):
            command = [str(binary), "bridge", *map(str, arguments)]
            result = subprocess.run(command, capture_output=True, text=True)
            commands.append({"command": command, "exit_code": result.returncode})
            assert result.returncode == expected, "synthetic CLI result mismatch"
            return json.loads(result.stdout)
        call(["init", "--target", target])
        inputs = []
        for name in ("ordinary", "branches", "tools", "multimodal", "batch-b"):
            source = json.loads((ROOT / f"examples/bridge001a/inputs/{name}.json").read_bytes())
            inputs.append((name, source, None, False))
        def single(number, time=None):
            message = {"id": "m", "author": {"role": "user"},
                       "content": {"content_type": "text", "parts": ["Synthetic numeric fixture"]},
                       "metadata": {"future": "NUMBER_TOKEN"}}
            if time is not None:
                message["create_time"] = time
                message["update_time"] = None
            return [{"id": "c", "current_node": "n", "mapping": {
                "n": {"id": "n", "parent": None, "children": [], "message": message}}}]
        numbers = ["1.00", "1e0", "123456789012345678901234567890",
                   "123456789012345678901234567891", "1e-9999999999999999999999999999"]
        for number in numbers:
            inputs.append(("exact-number", single(number), number, False))
        inputs.append(("milliseconds", single("0", 1790000000125), "0", True))
        telemetry = single("0")
        telemetry[0]["mapping"]["n"]["message"]["metadata"] = {
            "request_id": "synthetic-export-identifier", "client_request_id": "synthetic-client", "export_timestamp": 3}
        telemetry[0]["mapping"]["n"]["message"]["content"]["parts"] = ["SYNTHETIC-LARGE-" + "x" * (2 * 1024 * 1024)]
        inputs.append(("typed-telemetry-and-large-canonical-v2", telemetry, None, False))
        structured = [{}, {"id": "structured", "current_node": "b", "mapping": {
            "a": {"id": "a", "parent": None, "message": {"id": "a", "author": {"role": "assistant"},
                "content": {"content_type": "reasoning_recap", "content": "Synthetic recap\r\ntext\n"}}},
            "b": {"id": "b", "parent": "a", "message": {"id": "b", "author": {"role": "assistant"},
                "content": {"content_type": "thoughts", "source_analysis_msg_id": "unresolved-synthetic",
                            "thoughts": [{"content": "Synthetic thought", "summary": "Synthetic summary",
                                          "chunks": ["Synthetic chunk"], "finished": True}]}}}}}]
        inputs.append(("structured-and-quarantined", structured, None, False))
        assert len(inputs) == 13
        batch_by_case = []
        for index, (label, source, number, millis) in enumerate(inputs):
            # Conversation IDs differ between shards; message bytes and digest semantics remain unchanged.
            for entry in source:
                if entry:
                    entry["id"] = f"shard-{index}-" + entry["id"]
            raw = json.dumps(source, ensure_ascii=False, separators=(",", ":")).encode()
            if number is not None:
                raw = raw.replace(b'"NUMBER_TOKEN"', number.encode())
            path = sources / f"conversations-{index:03}.json"
            path.write_bytes(raw)
            path.chmod(0o600)
            common = ["import", "--source", path, "--namespace", "independent-check-fixture",
                      "--target", target, "--synthetic", "--commit", "--json"]
            if millis:
                common += ["--milliseconds"]
            if index == 12:
                common += ["--quarantine-empty-entries"]
            report = call(common)
            assert report["final_status"] == "committed"
            expected_version = "kouhai.canonical.v2" if len(raw) > 2 * 1024 * 1024 else "kouhai.canonical.v1"
            assert report["canonical_schema_version"] == expected_version
            repeated = call(common)
            assert repeated["final_status"] == "no_op"
            assert repeated["canonical_schema_version"] == expected_version
            batch_by_case.append(report["batch_id"])
            evidence["fixture_sources"].append({"case": label, "batch_id": report["batch_id"],
                                                "source_sha256": sha(raw), "source_bytes": len(raw),
                                                "canonical_schema_version": expected_version,
                                                "messages": report["counts"]["committed_records"]})
        assert run(target, sources, root / "verification") == 0
        summary = json.loads((root / "verification/verification-summary.json").read_text())
        assert summary["repeat_import"]["all_sources_have_no_op"]
        assert summary["sources_unchanged"] and summary["target_unchanged"]
        assert summary["counts"]["canonical_v1_batches"] == 12
        assert summary["counts"]["canonical_v2_batches"] == 1
        evidence["verification"] = summary
        connection = sqlite3.connect(target / "index.sqlite")

        def failed_run(label, expected):
            directory = root / label
            assert run(target, sources, directory) == 1
            result = json.loads((directory / "verification-summary.json").read_text())
            assert result["failure"]["code"] == expected, result["failure"]
            assert result["target_unchanged"] and result["sources_unchanged"]
            evidence["negative_checks"].append(result["failure"])

        def markdown(canonical):
            output = ("---\nschema_version: kouhai.bridge.canonical-archive.v1\nsource_sha256: "
                      + canonical["source"]["sha256"] + "\nstatus: unreviewed_evidence\n---\n\n# Imported conversation evidence\n")
            for event in canonical["events"]:
                for node in event["nodes"]:
                    if node["message"]["state"] != "value":
                        continue
                    message = node["message"]["value"]
                    output += "\n## Message " + message["identity"]["key"] + "\n\n"
                    if message["content"]["state"] != "value":
                        output += "[Opaque content retained with source locator in canonical snapshot]\n"
                        continue
                    for block in message["content"]["value"]:
                        if block["kind"] != "text":
                            output += "[Non-text evidence retained in canonical snapshot]\n"
                            continue
                        lines = block["text"].split("\n")
                        for line in lines[:-1]:
                            output += "> " + line.removesuffix("\r") + "\n"
                        if lines[-1]:
                            output += "> " + lines[-1] + "\n"
            return output.encode()

        def coherent_canonical_tamper(label, mutation, expected):
            # Rewrite the canonical, Markdown, manifest, and SQLite digests consistently.
            # The source and raw artifact remain intact, so shallow hash self-comparisons
            # would pass. Only independent source/projection checks can reject these.
            batch = batch_by_case[1]
            directory = target / "canonical-import"
            files = {ext: (directory / f"{batch}.{ext}").read_bytes()
                     for ext in ("canonical.json", "md", "manifest.json")}
            original_plan, original_sha = connection.execute(
                "SELECT plan,manifest_sha FROM ci_batches WHERE batch_id=?", (batch,)).fetchone()
            original_records = connection.execute("SELECT canonical_id,content_sha FROM ci_records").fetchall()
            original_observations = connection.execute(
                "SELECT record_index,version_sha,source_start,source_end FROM ci_observations WHERE batch_id=?",
                (batch,)).fetchall()
            plan = json.loads(original_plan)
            canonical = json.loads(files["canonical.json"])
            raw = (directory / f"{batch}.raw").read_bytes()
            mutation(canonical)
            canonical_bytes = compact(canonical)
            markdown_bytes = markdown(canonical)
            plan["files"]["canonical.json"] = sha(canonical_bytes)
            plan["files"]["md"] = sha(markdown_bytes)
            for index, record in enumerate(plan["records"]):
                message = canonical["events"][record["event_index"]]["nodes"][record["node_index"]]["message"]["value"]
                a, b = message["raw"]["byte_range"]
                record["byte_range"] = [a, b]
                record["version_sha"] = sha(raw[a:b])
                record["content_sha"] = content_digest(raw[a:b], message)
                connection.execute("UPDATE ci_records SET content_sha=? WHERE canonical_id=?",
                                   (record["content_sha"], record["canonical_id"]))
                connection.execute("UPDATE ci_observations SET version_sha=?,source_start=?,source_end=? WHERE batch_id=? AND record_index=?",
                                   (record["version_sha"], a, b, batch, index))
            encoded = compact(plan)
            connection.execute("UPDATE ci_batches SET plan=?,manifest_sha=? WHERE batch_id=?",
                               (encoded.decode(), sha(encoded), batch))
            connection.commit()
            for ext, data in (("canonical.json", canonical_bytes), ("md", markdown_bytes), ("manifest.json", encoded)):
                (directory / f"{batch}.{ext}").write_bytes(data)
            try:
                failed_run(label, expected)
            finally:
                for ext, data in files.items():
                    (directory / f"{batch}.{ext}").write_bytes(data)
                connection.execute("UPDATE ci_batches SET plan=?,manifest_sha=? WHERE batch_id=?", (original_plan, original_sha, batch))
                for record_id, digest in original_records:
                    connection.execute("UPDATE ci_records SET content_sha=? WHERE canonical_id=?", (digest, record_id))
                for index, digest, a, b in original_observations:
                    connection.execute("UPDATE ci_observations SET version_sha=?,source_start=?,source_end=? WHERE batch_id=? AND record_index=?",
                                       (digest, a, b, batch, index))
                connection.commit()

        def swap_message_locations(canonical):
            nodes = {node["mapping_key"]: node for node in canonical["events"][0]["nodes"]}
            a, b = nodes["a2"]["message"]["value"], nodes["a2-regen"]["message"]["value"]
            a["raw"], b["raw"] = b["raw"], a["raw"]
            a["version_sha256"], b["version_sha256"] = b["version_sha256"], a["version_sha256"]
        coherent_canonical_tamper("swapped-message-source", swap_message_locations, "source_pointer_binding_mismatch")
        def omit_block(canonical):
            next(node for node in canonical["events"][0]["nodes"] if node["mapping_key"] == "a2")["message"]["value"]["content"]["value"].pop()
        coherent_canonical_tamper("omitted-content-block", omit_block, "content_projection_coverage_mismatch")
        def erase_content(canonical):
            next(node for node in canonical["events"][0]["nodes"] if node["mapping_key"] == "a2")["message"]["value"]["content"] = {"state": "missing"}
        coherent_canonical_tamper("erased-content-field", erase_content, "content_projection_state_mismatch")
        duplicate_raw = b'{"a":"same","b":"same"}'
        # Both slices decode to the same value; only exact pointer/range binding distinguishes them.
        try:
            source_range_check({"raw": {"kind": "json", "pointer": "/a", "byte_range": [16, 22]}}, duplicate_raw)
            raise AssertionError("wrong equal-value source offset was accepted")
        except VerificationFailure as failure:
            assert str(failure) == "exact_source_range_mismatch"
            evidence["negative_checks"].append({"stage": "exact_source_range", "code": str(failure)})

        attempt = connection.execute("SELECT attempt_id,batch_id,status,report FROM ci_attempts WHERE status='no_op' LIMIT 1").fetchone()
        connection.execute("DELETE FROM ci_attempts WHERE attempt_id=?", (attempt[0],))
        connection.commit()
        failed_run("missing-repeat-attempt", "repeat_import_not_verified_for_all_sources")
        connection.execute("INSERT INTO ci_attempts VALUES(?,?,?,?)", attempt)
        connection.commit()
        changed_report = json.loads(attempt[3])
        changed_report["integrity"]["source_sha256"] = next(entry["source_sha256"] for entry in evidence["fixture_sources"]
                                                        if entry["batch_id"] != attempt[1])
        connection.execute("UPDATE ci_attempts SET report=? WHERE attempt_id=?", (json.dumps(changed_report), attempt[0]))
        connection.commit()
        failed_run("repeat-source-batch-mismatch", "attempt_source_batch_mismatch")
        connection.execute("UPDATE ci_attempts SET report=? WHERE attempt_id=?", (attempt[3], attempt[0]))
        connection.commit()

        changed_report = json.loads(attempt[3])
        changed_report["canonical_schema_version"] = ("kouhai.canonical.v2"
            if changed_report["canonical_schema_version"] == "kouhai.canonical.v1" else "kouhai.canonical.v1")
        connection.execute("UPDATE ci_attempts SET report=? WHERE attempt_id=?", (json.dumps(changed_report), attempt[0]))
        connection.commit()
        failed_run("repeat-contract-batch-mismatch", "attempt_contract_batch_mismatch")
        connection.execute("UPDATE ci_attempts SET report=? WHERE attempt_id=?", (attempt[3], attempt[0]))
        connection.commit()

        all_digests = []
        for batch in batch_by_case:
            encoded = connection.execute("SELECT plan FROM ci_batches WHERE batch_id=?", (batch,)).fetchone()[0]
            plan = json.loads(encoded)
            canonical = json.loads((target / f"canonical-import/{batch}.canonical.json").read_bytes())
            raw = (target / f"canonical-import/{batch}.raw").read_bytes()
            for record in plan["records"]:
                message = canonical["events"][record["event_index"]]["nodes"][record["node_index"]]["message"]["value"]
                a, b = message["raw"]["byte_range"]
                assert content_digest(raw[a:b], message) == record["content_sha"]
            all_digests.append(plan["records"][0]["content_sha"])
        # Canonical display text is checked against its retained raw string, independent
        # of a manifest that could otherwise have been rewritten alongside the artifact.
        record = plan["records"][0]
        message = canonical["events"][record["event_index"]]["nodes"][record["node_index"]]["message"]["value"]
        message["content"]["value"][0]["text"] = "Synthetic forged display text"
        try:
            text_projection_check(message, raw)
            raise AssertionError("text projection tampering was accepted")
        except VerificationFailure as failure:
            assert str(failure) == "text_projection_mismatch"
            evidence["negative_checks"].append({"stage": "text_projection", "code": str(failure)})
        assert all_digests[5] == all_digests[6]
        assert all_digests[7] != all_digests[8]
        assert decimal_parts("1e-9999999999999999999999999999") is None
        assert decimal_parts("-0.000") == ("0", 0)
        assert decimal_parts("100.000e-2") == ("1", 0)
        assert decimal_parts("1e" + "0" * 5000) == ("1", 0)
        assert decimal_parts("1e-" + "0" * 5000 + "1") == ("1", -1)
        evidence["numeric_cases"] = ["1.00_equals_1e0", "adjacent_large_integers_differ",
                                     "unsupported_exponent_preserved", "negative_zero_normalized",
                                     "milliseconds_timestamp_checked", "typed_telemetry_excluded"]
        # SQLite tampering is detected independently of the plan and source.
        first_id, original_sha = connection.execute("SELECT canonical_id,content_sha FROM ci_records LIMIT 1").fetchone()
        connection.execute("UPDATE ci_records SET content_sha=? WHERE canonical_id=?", ("0" * 64, first_id))
        connection.commit()
        assert run(target, sources, root / "tampered-db") == 1
        failure = json.loads((root / "tampered-db/verification-summary.json").read_text())
        assert failure["failure"]["code"] == "record_sqlite_content_mismatch"
        evidence["negative_checks"].append(failure["failure"])
        connection.execute("UPDATE ci_records SET content_sha=? WHERE canonical_id=?", (original_sha, first_id))
        connection.commit()
        # A changed source must not be silently matched to an unrelated committed batch.
        source_path = sources / "conversations-000.json"
        original = source_path.read_bytes()
        source_path.write_bytes(original + b" ")
        assert run(target, sources, root / "tampered-source") == 1
        failure = json.loads((root / "tampered-source/verification-summary.json").read_text())
        assert failure["failure"]["code"] == "batch_source_not_in_requested_corpus"
        evidence["negative_checks"].append(failure["failure"])
        source_path.write_bytes(original)
        connection.close()
        evidence["temporary_target_removed_after_test"] = True
    evidence["commands"] = commands
    evidence["status"] = "PASS"
    path = output / "independent-verifier-synthetic-evidence.json"
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w") as handle:
        json.dump(evidence, handle, ensure_ascii=False, indent=2)
        handle.write("\n")
    print(json.dumps({"status": "PASS", "source_shards": 13,
                      "content_digests_verified": summary["counts"]["content_digests_verified"],
                      "negative_checks": len(evidence["negative_checks"]), "evidence": str(path)}))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    arguments = parser.parse_args()
    main(arguments.binary.resolve(), arguments.output.resolve())
