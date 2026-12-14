"""Offline MB-005 CLI demonstration; fixed fiction only, no user transcript input."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
BIN = ROOT / "target/debug/kouhai-bridge"
FIXTURE = ROOT / "examples/bridge/review-story.json"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    original = FIXTURE.read_bytes()
    evidence = {}
    with tempfile.TemporaryDirectory(prefix="kouhai-checkpoint-demo-") as directory:
        work = Path(directory).resolve()
        store = work / "store"

        def call(command, *parts, ok=True):
            result = subprocess.run([str(BIN), command, str(store), *map(str, parts)], capture_output=True)
            if ok:
                assert result.returncode == 0, result.stderr.decode()
            else:
                assert result.returncode == 2 and not result.stdout
            return result.stdout

        def save(name, value):
            data = json.dumps(value, ensure_ascii=False, indent=2).encode() + b"\n"
            path = work / name
            path.write_bytes(data)
            evidence[name] = data
            return path

        call("archive-init")
        imported = json.loads(call("archive-import", FIXTURE))
        status = json.loads(call("archive-status"))
        request = {
            "schema": "kouhai.bridge.checkpoint-request.v1", "example_only": True,
            "key": "fictional-library", "scope": "conversation", "expected_revision": 0,
            "inputs": [{"raw_sha": imported["raw_sha"], "conversation_id": status["mappings"][0]["conversation_id"]}],
            "notes": [], "context_grants": [],
        }
        path = save("request-v1.json", request)
        preview = json.loads(call("checkpoint-preview", path))
        cursor = next(
            item["cursor"] for item in preview["package"]["observed"]
            if any(source["message_pointer"] == "/conversations/0/messages/1" for source in item["sources"])
        )
        request["notes"] = [
            {"kind": "inferred", "text": "虚构推测：馆方可能会稍后发布重新开放时间。", "sources": [cursor]},
            {"kind": "open_thread", "text": "虚构待办：开放时间尚未确认。", "sources": [cursor]},
        ]
        path = save("request-v1.json", request)
        preview = json.loads(call("checkpoint-preview", path))
        first = json.loads(call("checkpoint-update", path, preview["artifact_sha"]))
        retry = json.loads(call("checkpoint-update", path, preview["artifact_sha"]))
        assert first["revision"] == 1 and retry["no_op"]
        old = call("checkpoint-export", request["key"], "--format", "json")
        evidence["checkpoint-v1.json"] = old
        old_path = work / "old.json"
        old_path.write_bytes(old)

        delta = json.loads(original)
        message = delta["conversations"][0]["messages"][-1].copy()
        message.update(external_id="fixture-next-day", parent_id="fixture-assistant", role="user", original_role="user",
                       content=[{"type": "text", "text": "【虚构】下次继续核对图书馆开放时间；暂时不要把助手推测当作确认。"}])
        delta["conversations"][0]["messages"] = [message]
        delta["conversations"][0]["current_node"] = "fixture-next-day"
        delta_path = save("delta.json", delta)
        imported = json.loads(call("archive-import", delta_path))
        request["expected_revision"] = 1
        request["inputs"][0]["raw_sha"] = imported["raw_sha"]
        path = save("request-v2.json", request)
        preview = json.loads(call("checkpoint-preview", path))
        assert len(preview["package"]["cursor"]) == 4
        assert len(preview["package"]["delta"]) == 1
        second = json.loads(call("checkpoint-update", path, preview["artifact_sha"]))
        for format_name, suffix in [("json", "json"), ("markdown", "md")]:
            artifact = call("checkpoint-export", request["key"], "--format", format_name)
            evidence[f"checkpoint-v2.{suffix}"] = artifact
            file = work / f"current.{suffix}"
            file.write_bytes(artifact)
            call("checkpoint-check", file)
        call("checkpoint-check", old_path, ok=False)
        assert FIXTURE.read_bytes() == original
        report = {
            "example_only": True, "temporary_store_removed_after_demo": True,
            "first": first, "retry": retry, "second": second,
            "message_versions": 4, "delta_versions": 1,
            "fixture_unchanged": True, "old_package_rejected": True,
            "json_bytes": preview["json_bytes"], "markdown_bytes": preview["markdown_bytes"],
            "sha256": {name: hashlib.sha256(data).hexdigest() for name, data in evidence.items()},
        }
        evidence["lifecycle.json"] = json.dumps(report, ensure_ascii=False, indent=2).encode() + b"\n"
    if args.output:
        args.output.mkdir(mode=0o700, parents=False, exist_ok=False)
        for name, data in evidence.items():
            with (args.output / name).open("xb") as stream:
                os.chmod(stream.name, 0o600)
                stream.write(data)
    print(json.dumps(report, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
