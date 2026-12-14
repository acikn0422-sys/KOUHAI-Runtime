CREATE TABLE metadata(key TEXT PRIMARY KEY,value TEXT NOT NULL) STRICT;
CREATE TABLE snapshots(
 raw_sha TEXT PRIMARY KEY, normalized_sha TEXT NOT NULL, dataset_sha TEXT NOT NULL,
 source_id TEXT NOT NULL UNIQUE, batch_id TEXT NOT NULL UNIQUE,
 markdown_sha TEXT NOT NULL,state TEXT NOT NULL CHECK(state IN ('prepared','committed'))
) STRICT;
CREATE TABLE entities(
 id TEXT PRIMARY KEY,kind TEXT NOT NULL CHECK(kind IN ('conversation','message')),
 identity_key TEXT NOT NULL,UNIQUE(kind,identity_key)
) STRICT;
CREATE TABLE versions(
 id TEXT PRIMARY KEY,message_id TEXT NOT NULL REFERENCES entities(id),sha TEXT NOT NULL,
 UNIQUE(message_id,sha)
) STRICT;
CREATE TABLE conversation_refs(
 raw_sha TEXT NOT NULL REFERENCES snapshots(raw_sha) ON DELETE CASCADE,
 pointer TEXT NOT NULL,conversation_id TEXT NOT NULL REFERENCES entities(id),PRIMARY KEY(raw_sha,pointer)
) STRICT;
CREATE TABLE message_refs(
 raw_sha TEXT NOT NULL REFERENCES snapshots(raw_sha) ON DELETE CASCADE,pointer TEXT NOT NULL,
 conversation_id TEXT NOT NULL REFERENCES entities(id),message_id TEXT NOT NULL REFERENCES entities(id),
 version_id TEXT NOT NULL REFERENCES versions(id),container TEXT NOT NULL,
 byte_start INTEGER NOT NULL,byte_end INTEGER NOT NULL,PRIMARY KEY(raw_sha,pointer)
) STRICT;
