#!/usr/bin/env python3
"""Synthetic negative tests for the independent Core verifier.

Set KOUHAI_CORE_TEST_BINARY to a newly built CLI to run integration cases.
No user's source directory or production path is opened by this suite.
"""
import contextlib
import io
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tempfile
import unittest

import verify_core_import as verify

ROOT = Path(__file__).resolve().parents[1]
SENTINEL = "SYNTHETIC_PRIVATE_BODY_MUST_NOT_APPEAR_IN_REPORT"


class HelperTests(unittest.TestCase):
    def test_explicit_empty_text_not_fabricated(self):
        node = {"message": {"value": {"content": {"state": "value", "value": [
            {"kind": "text", "text": " \n\t"}]}}}}
        self.assertIsNone(verify.projection(node))
        node["message"]["value"]["content"]["value"].append({"kind": "text", "text": "one"})
        self.assertEqual(verify.projection(node), " \n\t\none")

    def test_reference_status_never_means_asset_restored(self):
        message = {"content": {"state": "value", "value": [{"kind": "reference"}]},
                   "attachments": {"state": "missing"}}
        self.assertEqual(verify.preservation(message, None), "metadata_reference_only")
        self.assertEqual(verify.preservation(message, "caption"), "partial")

    def test_unicode_whitespace_and_nul_index_boundaries(self):
        block = {"kind": "text", "text": "\u3000\u00a0"}
        node = {"message": {"value": {"content": {"state": "value", "value": [block]}}}}
        self.assertIsNone(verify.projection(node))
        block["text"] = "\x1c"
        self.assertEqual(verify.projection(node), "\x1c")
        block["text"] = "before\x00after"
        with self.assertRaisesRegex(verify.Failure, "nul_text_requires_review"):
            verify.projection(node)

    def test_symlink_input_rejected(self):
        with tempfile.TemporaryDirectory(prefix="kouhai-core-verifier-test-") as name:
            root = Path(name).resolve()
            (root / "target").write_text(SENTINEL)
            (root / "link").symlink_to(root / "target")
            with self.assertRaisesRegex(verify.Failure, "symlink_path_rejected"):
                verify.read(root / "link")

    def test_report_cannot_mutate_verified_store(self):
        with tempfile.TemporaryDirectory(prefix="kouhai-core-verifier-test-") as name:
            root = Path(name).resolve()
            source = root / "source"
            source.mkdir()
            for output in (root / "report", source / "report"):
                with self.assertRaisesRegex(verify.Failure, "report_must_be_outside_verified_stores"):
                    verify.verify(root, source, output)
                self.assertFalse(output.exists())


@unittest.skipUnless(os.environ.get("KOUHAI_CORE_TEST_BINARY"), "newly built CLI required")
class IntegrationTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.temporary = tempfile.TemporaryDirectory(prefix="kouhai-core-verifier-test-")
        cls.root = Path(cls.temporary.name).resolve()
        cls.root.chmod(0o700)
        cls.archive = cls.root / "source-archive"
        cls.baseline = cls.root / "baseline-core"
        source = cls.root / "synthetic.json"
        payload = json.loads((ROOT / "examples/bridge001b7/parent-only-branches.json").read_text())
        first = next(node["message"] for node in payload[0]["mapping"].values()
                     if isinstance(node.get("message"), dict))
        first["content"]["parts"] = [SENTINEL, {"content_type": "image_asset_pointer", "asset_pointer": "synthetic-unavailable-image"}]
        payload.insert(0, {})
        source.write_text(json.dumps(payload)); source.chmod(0o600)
        cls.cli("bridge", "init", "--target", cls.archive)
        cls.cli("bridge", "import", "--source", source, "--target", cls.archive,
                "--namespace", "independent-core-verifier-synthetic", "--synthetic", "--quarantine-empty-entries", "--commit")
        cls.cli("core", "init", "--target", cls.baseline, "--commit")
        cls.cli("core", "import", "--source", cls.archive, "--target", cls.baseline, "--commit")

    @classmethod
    def cli(cls, *args):
        result = subprocess.run([os.environ["KOUHAI_CORE_TEST_BINARY"], *map(str, args)],
                                cwd=ROOT, capture_output=True)
        if result.returncode:
            raise AssertionError("synthetic_fixture_cli_failed_exit_" + str(result.returncode))

    @classmethod
    def tearDownClass(cls):
        cls.temporary.cleanup()

    def setUp(self):
        self.target = self.root / self._testMethodName
        shutil.copytree(self.baseline, self.target)

    def check(self, expected):
        output = self.root / (self._testMethodName + "-report")
        stdout = io.StringIO()
        with contextlib.redirect_stdout(stdout):
            result = verify.verify(self.target, self.archive, output)
        report = (output / "verification-summary.json").read_text()
        self.assertNotIn(SENTINEL, report + stdout.getvalue())
        self.assertEqual(result, expected, json.loads(report).get("failure"))
        self.assertTrue(json.loads(report)["target_unchanged"])
        self.assertTrue(json.loads(report)["source_archive_unchanged"])

    def mutate(self, statement):
        with contextlib.closing(sqlite3.connect(self.target / "memory.sqlite")) as connection:
            with connection:
                connection.execute(statement)

    def test_complete_mapping_and_no_private_report(self):
        self.check(0)

    def test_changed_text_rejected_even_when_trigger_updates_fts(self):
        self.mutate("UPDATE evidence_messages SET available_text='changed' WHERE row_id=(SELECT min(row_id) FROM evidence_messages)")
        self.check(1)

    def test_changed_provenance_rejected(self):
        self.mutate("UPDATE evidence_observations SET provenance_json='{}'")
        self.check(1)

    def test_changed_branch_rejected(self):
        self.mutate("UPDATE evidence_messages SET graph_json='{}'")
        self.check(1)

    def test_missing_index_entry_rejected(self):
        self.mutate("DELETE FROM evidence_fts WHERE rowid=(SELECT min(rowid) FROM evidence_fts)")
        self.check(1)

    def test_changed_index_text_rejected(self):
        self.mutate("UPDATE evidence_fts SET available_text='wrong index text'")
        self.check(1)

    def test_false_restored_asset_status_rejected(self):
        self.mutate("UPDATE evidence_messages SET restoration_status='fully_preserved' WHERE restoration_status='partial'")
        self.check(1)

    def test_changed_raw_archive_rejected(self):
        path = next((self.target / "archive").glob("*.raw"))
        with path.open("ab") as stream:
            stream.write(b" ")
        self.check(1)

    def test_migration_claim_does_not_hide_modified_schema(self):
        self.mutate("DROP TRIGGER evidence_message_insert")
        self.check(1)


if __name__ == "__main__":
    unittest.main()
