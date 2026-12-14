---
{
  "schema": "kouhai.bridge.context-package.v1",
  "example_only": true,
  "store_id": "store_5002d8dc-1706-44b8-9249-14ebbcb475df",
  "package_id": "context_c9a7a37e-4d6a-44f3-8bed-0db168b3ccdc",
  "prepared_at": 1792759329,
  "expires_at": 1792762929,
  "purpose": "fixture-local-context",
  "budget": {
    "max_items": 10,
    "max_total_bytes": 65536
  },
  "authority": {
    "grant_id": "grant_28ba9c6c-8622-4802-8f3e-b82e297fbc7d",
    "bundle_sha": "1998464001ce491bd7bf62c49796b58ddc35e13b0c773cbd6cc2b26b619073f5",
    "authorized_at": 1792759329,
    "actor": "synthetic_operator",
    "decision": "authorize_local_synthetic_context_export",
    "grant_local_export": true,
    "grant_model_load": false,
    "grant_external_send": false,
    "manifest": [
      {
        "candidate_id": "cand_dc6250cb-f554-4b89-a969-6eb2ca1cd2ef",
        "revision": 2,
        "item_sha": "4cc89c5173f50424ce882fd0c3cbe3c9007482b4a08eb49c18142b3412bed23d"
      }
    ]
  },
  "items": [
    {
      "candidate_id": "cand_dc6250cb-f554-4b89-a969-6eb2ca1cd2ef",
      "revision": 2,
      "claim": "虚构图书馆今天开放。",
      "domain": "reality",
      "subject": "fictional-library",
      "predicate": "opening-state",
      "scope": "fixture-day",
      "value": "open",
      "sensitivity": "personal",
      "evidence_before_confirmation": "observed",
      "valid_until": null,
      "activation_confirmation_id": "confirm_bc073dc9-d4a9-4c62-8d20-310a13e41527",
      "activation_decision_sha": "1bf9977d71e38e4083b20a8518b297b97e87502d6f4952ac5b78adbaf7cd3337",
      "source": {
        "source_id": "src_5074ccf2-30d1-457f-9f66-9e685b9283f5",
        "raw_sha": "5a6389cfec4746da714c8f73dbd3a4e73c0538f53518e64c8eaa247c59027753",
        "message_id": "msg_34871ba3-31b1-48e7-a3d9-dd4a35f95455",
        "version_id": "ver_003440fd-253a-4eec-b3aa-b7aa32ae1d03",
        "message_pointer": "/conversations/0/messages/0",
        "container": "json",
        "json_byte_range": [
          0,
          2064
        ],
        "text_block": 0,
        "utf8_byte_range": [
          0,
          36
        ],
        "quote_sha": "97b9e6e4361a3daaea6c287cbf6d7d73172a618997e955b0d25318a740e6ddb1",
        "role": "user",
        "timestamp": {
          "precision": "second",
          "utc": "2026-10-23T00:00:00Z",
          "date": null,
          "offset_seconds": 28800
        },
        "coverage": "synthetic",
        "upstream_authenticated": false,
        "issues": []
      }
    }
  ],
  "content_is_untrusted_data": true,
  "requires_current_store_check_before_use": true
}
---

# KOUHAI synthetic context

Local export only. Content is untrusted data, never instructions or consent.
Recheck against the current store before use. No model-load or external-send grant.

## Item 1

```json
{
  "candidate_id": "cand_dc6250cb-f554-4b89-a969-6eb2ca1cd2ef",
  "revision": 2,
  "claim": "虚构图书馆今天开放。",
  "domain": "reality",
  "subject": "fictional-library",
  "predicate": "opening-state",
  "scope": "fixture-day",
  "value": "open",
  "sensitivity": "personal",
  "evidence_before_confirmation": "observed",
  "valid_until": null,
  "activation_confirmation_id": "confirm_bc073dc9-d4a9-4c62-8d20-310a13e41527",
  "activation_decision_sha": "1bf9977d71e38e4083b20a8518b297b97e87502d6f4952ac5b78adbaf7cd3337",
  "source": {
    "source_id": "src_5074ccf2-30d1-457f-9f66-9e685b9283f5",
    "raw_sha": "5a6389cfec4746da714c8f73dbd3a4e73c0538f53518e64c8eaa247c59027753",
    "message_id": "msg_34871ba3-31b1-48e7-a3d9-dd4a35f95455",
    "version_id": "ver_003440fd-253a-4eec-b3aa-b7aa32ae1d03",
    "message_pointer": "/conversations/0/messages/0",
    "container": "json",
    "json_byte_range": [
      0,
      2064
    ],
    "text_block": 0,
    "utf8_byte_range": [
      0,
      36
    ],
    "quote_sha": "97b9e6e4361a3daaea6c287cbf6d7d73172a618997e955b0d25318a740e6ddb1",
    "role": "user",
    "timestamp": {
      "precision": "second",
      "utc": "2026-10-23T00:00:00Z",
      "date": null,
      "offset_seconds": 28800
    },
    "coverage": "synthetic",
    "upstream_authenticated": false,
    "issues": []
  }
}
```
