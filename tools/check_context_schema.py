"""Independent context-package structure checks; not proof of current consent/expiry."""
import copy
import hashlib
import json
from pathlib import Path
import unittest
from jsonschema import Draft202012Validator, ValidationError
ROOT = Path(__file__).resolve().parents[1]
SCHEMA = json.loads((ROOT / 'schemas/context-package-v1.schema.json').read_text())
FIXTURE = json.loads((ROOT / 'examples/bridge/context-package.json').read_text())

class ContextSchema(unittest.TestCase):
    def invalid(self, value):
        with self.assertRaises(ValidationError):
            Draft202012Validator(SCHEMA).validate(value)

    def test_schema_and_historical_synthetic_example(self):
        Draft202012Validator.check_schema(SCHEMA)
        Draft202012Validator(SCHEMA).validate(FIXTURE)

    def test_markdown_archive_locator_container(self):
        value = copy.deepcopy(FIXTURE)
        value['items'][0]['source']['container'] = 'markdown_frontmatter'
        Draft202012Validator(SCHEMA).validate(value)

    def test_markdown_frontmatter_matches_json(self):
        text = (ROOT / 'examples/bridge/context-package.md').read_text()
        self.assertEqual(json.loads(text.split('---\n', 2)[1]), FIXTURE)

    def test_manifest_matches_every_exported_item(self):
        self.assertEqual(len(FIXTURE['authority']['manifest']), len(FIXTURE['items']))
        for approval, item in zip(FIXTURE['authority']['manifest'], FIXTURE['items']):
            self.assertEqual((approval['candidate_id'], approval['revision']), (item['candidate_id'], item['revision']))
            # serde compact JSON preserves struct insertion order and emits UTF-8.
            data = json.dumps(item, ensure_ascii=False, separators=(',', ':')).encode()
            self.assertEqual(approval['item_sha'], hashlib.sha256(data).hexdigest())

    def test_required_provenance_and_version(self):
        for key in ['version_id', 'raw_sha', 'message_pointer', 'quote_sha']:
            value = copy.deepcopy(FIXTURE)
            del value['items'][0]['source'][key]
            self.invalid(value)

    def test_no_widening_model_send_or_real_data_grants(self):
        for key in ['grant_model_load', 'grant_external_send']:
            value = copy.deepcopy(FIXTURE)
            value['authority'][key] = True
            self.invalid(value)
        value = copy.deepcopy(FIXTURE)
        value['example_only'] = False
        self.invalid(value)

    def test_unknown_fields_and_source_quotes_are_not_accepted(self):
        for location in [(), ('items', 0, 'source'), ('authority',)]:
            value = copy.deepcopy(FIXTURE)
            ref = value
            for part in location:
                ref = ref[part]
            ref['exact_quote'] = 'unapproved extra content'
            self.invalid(value)

    def test_budget_and_expiry_are_required_and_bounded(self):
        value = copy.deepcopy(FIXTURE)
        del value['expires_at']
        self.invalid(value)
        for max_bytes in [0, 2097153]:
            value = copy.deepcopy(FIXTURE)
            value['budget']['max_total_bytes'] = max_bytes
            self.invalid(value)

if __name__ == '__main__':
    unittest.main()
