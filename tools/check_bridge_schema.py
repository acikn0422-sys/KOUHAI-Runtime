"""Independent Draft 2020-12 contract checks; dev-only dependency: jsonschema 4.x."""
import copy
import json
from pathlib import Path
import unittest
from jsonschema import Draft202012Validator, ValidationError

ROOT = Path(__file__).resolve().parents[1]
SCHEMA = json.loads((ROOT / "schemas/bridge-exchange-v1.schema.json").read_text())
FIXTURE = json.loads((ROOT / "examples/bridge/synthetic.json").read_text())


class SchemaContract(unittest.TestCase):
    def test_meta_schema_and_synthetic_fixture(self):
        Draft202012Validator.check_schema(SCHEMA)
        Draft202012Validator(SCHEMA).validate(FIXTURE)

    def test_markdown_same_envelope(self):
        md = (ROOT / "examples/bridge/synthetic.md").read_text()
        envelope = json.loads(md.split("---\n", 2)[1])
        self.assertEqual(envelope, FIXTURE)
        Draft202012Validator(SCHEMA).validate(envelope)

    def assert_invalid(self, value):
        with self.assertRaises(ValidationError):
            Draft202012Validator(SCHEMA).validate(value)

    def test_unknown_schema(self):
        value = copy.deepcopy(FIXTURE)
        value["schema_version"] = "future"
        self.assert_invalid(value)

    def test_no_imported_consent(self):
        value = copy.deepcopy(FIXTURE)
        value["consent"] = "granted"
        self.assert_invalid(value)

    def test_unknown_block(self):
        value = copy.deepcopy(FIXTURE)
        value["conversations"][0]["messages"][0]["content"][0] = {"type": "execute", "command": "ignored"}
        self.assert_invalid(value)

    def test_nullable_is_required(self):
        value = copy.deepcopy(FIXTURE)
        del value["conversations"][0]["messages"][0]["parent_id"]
        self.assert_invalid(value)

    def test_identity_namespace_constraints(self):
        value = copy.deepcopy(FIXTURE)
        value["dataset_id"] = "../another"
        self.assert_invalid(value)

    def test_unknown_inventory_differs_from_empty(self):
        value = copy.deepcopy(FIXTURE)
        value["conversations"][0]["attachments"] = None
        Draft202012Validator(SCHEMA).validate(value)
        value["conversations"][0]["attachments"] = []
        Draft202012Validator(SCHEMA).validate(value)


if __name__ == "__main__":
    unittest.main()
