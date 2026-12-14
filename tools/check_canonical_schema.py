"""BRIDGE-001-A independent JSON Schema + selected semantic contract tests (synthetic only).
Dev dependency: jsonschema 4.x. This tool never imports a conversation or reads referenced paths.
"""
import copy
from decimal import Decimal
import hashlib
import json
from pathlib import Path
import unittest
from jsonschema import Draft202012Validator, ValidationError

ROOT = Path(__file__).resolve().parents[1]
FIXTURES = ROOT / "examples/bridge001a"
SCHEMA = json.loads((ROOT / "schemas/canonical-event-v1.schema.json").read_text())
VALIDATOR = Draft202012Validator(SCHEMA)
SCHEMA_V2 = json.loads((ROOT / "schemas/canonical-event-v2.schema.json").read_text())
VALIDATORS = {
    "kouhai.canonical.v1": VALIDATOR,
    "kouhai.canonical.v2": Draft202012Validator(SCHEMA_V2),
}


def validate_canonical(c):
    """Select the exact declared contract; unknown versions never fall back to v1/v2."""
    version = c.get("schema_version")
    validator = VALIDATORS.get(version) if isinstance(version, str) else None
    if validator is None:
        raise ValidationError("unsupported_canonical_version", validator="enum",
                              validator_value=list(VALIDATORS), instance=version,
                              path=["schema_version"],
                              schema_path=["properties", "schema_version", "enum"])
    validator.validate(c)


def load(name):
    return json.loads((FIXTURES / "expected" / f"{name}.canonical.json").read_text())


def digest(value):
    return hashlib.sha256(json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode()).hexdigest()


def get_value(field):
    return field.get("value") if field["state"] == "value" else None


def identity(namespace, kind, cid, local=None):
    if not isinstance(cid, str) or not cid.strip() or "\0" in cid:
        return {"state": "unresolved"}
    if kind != "conversation" and (not isinstance(local, str) or not local.strip() or "\0" in local):
        return {"state": "unresolved"}
    return {"state": "resolved", "key": digest(["kouhai.canonical.identity.v1", namespace, "chatgpt", kind, cid, local])}


def pointer(document, path):
    for token in path.split("/")[1:]:
        token = token.replace("~1", "/").replace("~0", "~")
        document = document[int(token)] if isinstance(document, list) else document[token]
    return document


def resolved_graph_check(event):
    """Validate both explicit children and the absent-children parent-only dialect."""
    nodes = {n["mapping_key"]: n for n in event["nodes"]}
    assert len(nodes) == len(event["nodes"])
    roots = [n for n in nodes.values() if n["parent"]["state"] == "null"]
    assert len(roots) == 1
    parent_children = {key: [] for key in nodes}
    for key, node in nodes.items():
        parent = get_value(node["parent"])
        if parent in parent_children:
            parent_children[parent].append(key)
    effective = {}
    for key, node in nodes.items():
        children = node["children"]
        if children["state"] == "missing":
            effective[key] = sorted(parent_children[key])
        else:
            values = get_value(children)
            assert isinstance(values, list) and len(values) == len(set(values))
            effective[key] = values
    for key, node in nodes.items():
        parent = get_value(node["parent"])
        if node["parent"]["state"] != "null":
            assert parent in nodes and key in effective[parent]
        for child in effective[key]:
            assert child in nodes and get_value(nodes[child]["parent"]) == key
        seen = set()
        cursor = key
        while cursor is not None:
            assert cursor not in seen and cursor in nodes
            seen.add(cursor)
            cursor = get_value(nodes[cursor]["parent"])
        assert roots[0]["mapping_key"] in seen
    keys = event["active_path"]["node_keys"]
    assert keys[0] == roots[0]["mapping_key"]
    assert keys[-1] == get_value(event["current_node"])
    for parent, child in zip(keys, keys[1:]):
        assert get_value(nodes[child]["parent"]) == parent


def semantic_check(c, parse_number=Decimal):
    """Selected executable invariants; NOT a complete production canonical consumer validator."""
    validate_canonical(c)
    source = c["source"]
    raw = source["raw_utf8"].encode("utf-8")
    assert source["byte_length"] == len(raw)
    assert source["sha256"] == hashlib.sha256(raw).hexdigest()
    original = json.loads(raw, parse_float=parse_number, parse_int=parse_number) if source["format"] == "chatgpt_mapping_json" else None

    def walk(value):
        if isinstance(value, list):
            for item in value:
                walk(item)
        if isinstance(value, dict):
            if "byte_range" in value:
                a, b = value["byte_range"]
                assert 0 <= a <= b <= len(raw)
                fragment = raw[a:b].decode("utf-8")
                if value["kind"] == "json":
                    assert original is not None
                    assert pointer(original, value["pointer"]) == json.loads(fragment, parse_float=parse_number, parse_int=parse_number)
            for item in value.values():
                walk(item)
    walk(c)
    ns = source["namespace"]
    ids = [get_value(e["external_id"]) for e in c["events"]]
    for event in c["events"]:
        cid = get_value(event["external_id"])
        duplicate = cid is not None and ids.count(cid) > 1
        expected = {"state": "unresolved"} if duplicate or event["kind"] == "opaque_document" else identity(ns, "conversation", cid)
        assert event["identity"] == expected
        loc = event["raw"]
        ordered_loc = {"kind": loc["kind"]}
        if loc["kind"] == "json":
            ordered_loc["pointer"] = loc["pointer"]
        ordered_loc["byte_range"] = loc["byte_range"]
        assert event["occurrence_key"] == digest(["kouhai.canonical.occurrence.v1", ns, source["sha256"], ordered_loc, event["kind"]])
        nodes = {n["mapping_key"]: n for n in event["nodes"]}
        assert len(nodes) == len(event["nodes"])
        mids = [get_value(get_value(n["message"])["external_id"]) for n in nodes.values() if get_value(n["message"]) is not None]
        for key, node in nodes.items():
            if original is not None and node["raw"]["kind"] == "json":
                source_node = pointer(original, node["raw"]["pointer"])
                assert ("children" not in source_node) == (node["children"]["state"] == "missing")
            assert node["identity"] == ({"state": "unresolved"} if duplicate else identity(ns, "node", cid, key))
            message = get_value(node["message"])
            if message is not None:
                mid = get_value(message["external_id"])
                assert message["identity"] == ({"state": "unresolved"} if duplicate or (mid is not None and mids.count(mid) > 1) else identity(ns, "message", cid, mid))
                a, b = message["raw"]["byte_range"]
                assert message["version_sha256"] == hashlib.sha256(raw[a:b]).hexdigest()
                role = get_value(message["original_role"])
                assert message["role"] == (role if role in {"system", "developer", "user", "assistant", "tool"} else "unknown")
        active = event["active_path"]
        if active["status"] == "resolved":
            resolved_graph_check(event)
        else:
            assert active["node_keys"] == []


class CanonicalContract(unittest.TestCase):
    def test_v1_capacity_contract_is_preserved(self):
        self.assertEqual(SCHEMA["$defs"]["source"]["properties"]["byte_length"]["maximum"], 2 * 1024 * 1024)
        c = load("ordinary")
        c["source"]["byte_length"] = 2 * 1024 * 1024 + 1
        with self.assertRaises(ValidationError):
            validate_canonical(c)

    def test_v2_capacity_boundary_without_allocating_64_mib_payload(self):
        # Schema-only metadata checks; semantic_check separately binds byte_length to raw.
        Draft202012Validator.check_schema(SCHEMA_V2)
        c = load("ordinary")
        c["schema_version"] = "kouhai.canonical.v2"
        c["source"]["byte_length"] = 64 * 1024 * 1024
        validate_canonical(c)
        c["source"]["byte_length"] += 1
        with self.assertRaises(ValidationError):
            validate_canonical(c)

    def test_actual_large_source_uses_v2_and_retains_identity_and_locations(self):
        c = load("ordinary")
        identities = [node["identity"] for node in c["events"][0]["nodes"]]
        raw = c["source"]["raw_utf8"]
        raw += " " * (2 * 1024 * 1024 + 17 - len(raw.encode()))
        c["source"].update(raw_utf8=raw, byte_length=len(raw.encode()), sha256=hashlib.sha256(raw.encode()).hexdigest())
        for event in c["events"]:
            locator = {"kind": event["raw"]["kind"], "pointer": event["raw"]["pointer"], "byte_range": event["raw"]["byte_range"]}
            event["occurrence_key"] = digest(["kouhai.canonical.occurrence.v1", c["source"]["namespace"], c["source"]["sha256"], locator, event["kind"]])
        with self.assertRaises(ValidationError):
            semantic_check(c)
        c["schema_version"] = "kouhai.canonical.v2"
        semantic_check(c)
        self.assertEqual([node["identity"] for node in c["events"][0]["nodes"]], identities)

    def test_unknown_canonical_version_has_no_fallback(self):
        c = load("ordinary")
        c["schema_version"] = "kouhai.canonical.future"
        with self.assertRaises(ValidationError):
            semantic_check(c)

    def test_schema_and_all_goldens_with_semantic_invariants(self):
        Draft202012Validator.check_schema(SCHEMA)
        files = sorted((FIXTURES / "expected").glob("*.canonical.json"))
        self.assertEqual(len(files), 9)
        for path in files:
            with self.subTest(fixture=path.name):
                semantic_check(json.loads(path.read_text()))

    def invalid(self, mutate):
        c = load("ordinary")
        mutate(c)
        with self.assertRaises(ValidationError):
            VALIDATOR.validate(c)

    def test_version_and_unknown_fields_fail_closed(self):
        self.invalid(lambda c: c.update(schema_version="future"))
        self.invalid(lambda c: c.update(consent="granted"))
        self.invalid(lambda c: c["events"][0].update(activate=True))

    def test_missing_null_unknown_cannot_collapse(self):
        self.invalid(lambda c: c["events"][0].pop("current_node"))
        self.invalid(lambda c: c["events"][0].update(current_node=None))
        self.invalid(lambda c: c["events"][0].update(current_node={"state": "unknown"}))
        self.invalid(lambda c: c["events"][0].update(current_node={"state": "null", "value": "a2"}))

    def test_unresolved_path_cannot_claim_a_sequence(self):
        self.invalid(lambda c: c["events"][0]["active_path"].update(status="unresolved"))
        self.invalid(lambda c: c["events"][0]["active_path"].update(node_keys=[]))

    def test_raw_and_authorization_metadata_are_private_and_unverified(self):
        self.invalid(lambda c: c["source"].update(authenticity="verified"))
        self.invalid(lambda c: c["source"].update(coverage="complete"))
        self.invalid(lambda c: c["source"].update(namespace="../account"))
        self.invalid(lambda c: c["source"].update(sha256="not-a-hash"))

    def test_non_synthetic_future_sources_stay_partial(self):
        c = load("ordinary")
        c["source"].update(provenance="claimed_original_export", coverage="partial")
        VALIDATOR.validate(c)
        c["source"]["coverage"] = "synthetic"
        with self.assertRaises(ValidationError):
            VALIDATOR.validate(c)

    def test_summary_cannot_claim_verbatim_source(self):
        c = load("summary")
        c["source"].update(provenance="assistant_summary", coverage="partial")
        VALIDATOR.validate(c)
        c["source"]["fidelity"] = "verbatim_record"
        with self.assertRaises(ValidationError):
            VALIDATOR.validate(c)

    def test_opaque_document_cannot_invent_nodes(self):
        c = load("summary")
        c["events"][0]["nodes"] = load("ordinary")["events"][0]["nodes"]
        with self.assertRaises(ValidationError):
            VALIDATOR.validate(c)

    def test_timestamp_lexemes_preserve_fraction_and_exponent(self):
        c = load("ordinary")
        for lexical in ["-0", "1790000000.123456789", "1.234567890123456789e+8"]:
            c["events"][0]["create_time"] = {"state": "unix_seconds", "lexeme": lexical}
            VALIDATOR.validate(c)
        for lexical in ["NaN", "2026-10-25", "01", "+12"]:
            c["events"][0]["create_time"]["lexeme"] = lexical
            with self.assertRaises(ValidationError):
                VALIDATOR.validate(c)

    def test_locator_shape_and_escape_contract(self):
        self.invalid(lambda c: c["events"][0]["raw"].update(pointer="/bad~2"))
        self.invalid(lambda c: c["events"][0]["raw"].update(byte_range=[-1, 3]))
        self.invalid(lambda c: c["events"][0]["raw"].update(byte_range=[0]))

    def test_semantics_detect_source_tampering(self):
        for mutate in [lambda c: c["source"].update(raw_utf8=c["source"]["raw_utf8"]+" "), lambda c: c["events"][0]["raw"].update(byte_range=[1, 2]), lambda c: c["events"][0]["identity"].update(key="0"*64)]:
            c=load("ordinary");mutate(c)
            with self.assertRaises((AssertionError, ValueError)):
                semantic_check(c)

    def test_semantics_detect_false_branch_and_role(self):
        c=load("branches");c["events"][0]["active_path"]["node_keys"]=["root","u1","a1","u2-edit","a2-regen"]
        with self.assertRaises(AssertionError):
            semantic_check(c)
        c=load("ordinary");m=next(n for n in c["events"][0]["nodes"] if n["mapping_key"]=="u1")["message"]["value"];m["role"]="system"
        with self.assertRaises(AssertionError):
            semantic_check(c)

    def test_parent_only_graph_preserves_missing_and_accepts_all_branches(self):
        event = load("branches")["events"][0]
        for node in event["nodes"]:
            node["children"] = {"state": "missing"}
        before = copy.deepcopy(event)
        resolved_graph_check(event)
        self.assertEqual(event, before)

    def test_parent_only_graph_rejects_explicit_empty_null_and_unknown_children(self):
        for children in [{"state": "value", "value": []}, {"state": "null"}, {"state": "unknown"}]:
            event = load("branches")["events"][0]
            for node in event["nodes"]:
                node["children"] = {"state": "missing"}
            next(n for n in event["nodes"] if n["mapping_key"] == "u2")["children"] = children
            with self.assertRaises(AssertionError):
                resolved_graph_check(event)

    def test_parent_only_graph_rejects_dangling_parent_cycle_and_duplicate_children(self):
        for broken in ["dangling", "cycle", "duplicate", "missing_parent", "false_path"]:
            event = load("branches")["events"][0]
            for node in event["nodes"]:
                node["children"] = {"state": "missing"}
            nodes = {n["mapping_key"]: n for n in event["nodes"]}
            if broken == "dangling":
                nodes["a2"]["parent"] = {"state": "value", "value": "absent"}
            elif broken == "cycle":
                nodes["u2"]["parent"] = {"state": "value", "value": "a2"}
            elif broken == "duplicate":
                nodes["u2"]["children"] = {"state": "value", "value": ["a2", "a2", "a2-regen"]}
            elif broken == "missing_parent":
                nodes["a2"]["parent"] = {"state": "missing"}
            else:
                event["active_path"]["node_keys"] = ["root", "u1", "a1", "u2-edit", "a2-regen"]
            with self.assertRaises(AssertionError):
                resolved_graph_check(event)

    def test_semantics_rejects_missing_children_claim_when_original_is_explicit(self):
        c = load("ordinary")
        c["events"][0]["nodes"][0]["children"] = {"state": "missing"}
        with self.assertRaises(AssertionError):
            semantic_check(c)

    def test_fixture_inventory_and_original_bytes(self):
        manifest=json.loads((FIXTURES/"manifest.json").read_text())
        self.assertTrue(manifest["synthetic_only"])
        listed={entry["file"] for entry in manifest["inputs"]}
        self.assertEqual(listed,{p.name for p in (FIXTURES/"inputs").iterdir()})
        for entry in manifest["inputs"]:
            raw=(FIXTURES/"inputs"/entry["file"]).read_bytes()
            self.assertEqual(hashlib.sha256(raw).hexdigest(),entry["sha256"])
            if entry["expected"]:
                c=json.loads((FIXTURES/"expected"/entry["expected"]).read_text())
                self.assertEqual(c["source"]["raw_utf8"].encode(),raw)

if __name__ == "__main__":
    unittest.main()
