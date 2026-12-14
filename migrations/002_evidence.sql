-- Evidence archive projection inside the existing Memory Core database.
-- This layer grants no semantic-memory or context authorization.
CREATE TABLE evidence_batches (
 batch_id TEXT PRIMARY KEY NOT NULL,
 source_sha TEXT NOT NULL CHECK(length(source_sha)=64 AND source_sha NOT GLOB '*[^0-9a-f]*'),
 manifest_sha TEXT NOT NULL CHECK(length(manifest_sha)=64 AND manifest_sha NOT GLOB '*[^0-9a-f]*'),
 archive_relpath TEXT NOT NULL,
 plan_json TEXT NOT NULL CHECK(json_valid(plan_json)),
 plan_sha TEXT NOT NULL CHECK(length(plan_sha)=64 AND plan_sha NOT GLOB '*[^0-9a-f]*'),
 state TEXT NOT NULL CHECK(state IN ('staging','prepared','committed','aborted')),
 finalized INTEGER NOT NULL DEFAULT 0 CHECK(finalized IN (0,1)),
 created_at INTEGER NOT NULL DEFAULT(unixepoch()),
 CHECK(finalized=0 OR state IN ('committed','aborted'))
) STRICT;
CREATE TABLE evidence_messages (
 row_id INTEGER PRIMARY KEY,
 canonical_id TEXT NOT NULL UNIQUE CHECK(length(canonical_id)=64 AND canonical_id NOT GLOB '*[^0-9a-f]*'),
 content_sha TEXT NOT NULL CHECK(length(content_sha)=64 AND content_sha NOT GLOB '*[^0-9a-f]*'),
 first_batch TEXT NOT NULL REFERENCES evidence_batches(batch_id),
 conversation_id TEXT NOT NULL,
 source_conversation_id TEXT NOT NULL,
 source_node_id TEXT NOT NULL,
 source_message_id TEXT,
 role TEXT NOT NULL,
 content_type TEXT NOT NULL,
 available_text TEXT,
 canonical_json TEXT NOT NULL CHECK(json_valid(canonical_json)),
 provenance_json TEXT NOT NULL CHECK(json_valid(provenance_json)),
 graph_json TEXT NOT NULL CHECK(json_valid(graph_json)),
 restoration_status TEXT NOT NULL CHECK(restoration_status IN ('fully_preserved','text_preserved','metadata_reference_only','partial','unsupported','unrecoverable')),
 index_status TEXT NOT NULL CHECK(index_status IN ('indexed','no_text')),
 CHECK((index_status='indexed' AND available_text IS NOT NULL AND length(available_text)>0) OR (index_status='no_text' AND available_text IS NULL))
) STRICT;
CREATE TABLE evidence_observations (
 batch_id TEXT NOT NULL REFERENCES evidence_batches(batch_id),
 record_index INTEGER NOT NULL,
 canonical_id TEXT NOT NULL REFERENCES evidence_messages(canonical_id),
 version_sha TEXT NOT NULL CHECK(length(version_sha)=64 AND version_sha NOT GLOB '*[^0-9a-f]*'),
 event_index INTEGER NOT NULL CHECK(event_index>=0),
 node_index INTEGER NOT NULL CHECK(node_index>=0),
 source_start INTEGER NOT NULL CHECK(source_start>=0),
 source_end INTEGER NOT NULL CHECK(source_end>=source_start),
 canonical_json TEXT NOT NULL CHECK(json_valid(canonical_json)),
 provenance_json TEXT NOT NULL CHECK(json_valid(provenance_json)),
 graph_json TEXT NOT NULL CHECK(json_valid(graph_json)),
 PRIMARY KEY(batch_id,record_index),
 UNIQUE(batch_id,canonical_id)
) STRICT;
CREATE TABLE evidence_attempts (
 sequence INTEGER PRIMARY KEY,
 attempt_id TEXT NOT NULL UNIQUE,
 batch_id TEXT,
 outcome TEXT NOT NULL CHECK(outcome IN ('committed','no_op','recovered','aborted','conflict')),
 at INTEGER NOT NULL DEFAULT(unixepoch())
) STRICT;
CREATE VIRTUAL TABLE evidence_fts USING fts5(canonical_id UNINDEXED, available_text, tokenize='trigram case_sensitive 1');
CREATE TRIGGER evidence_message_insert AFTER INSERT ON evidence_messages
WHEN new.index_status='indexed'
BEGIN INSERT INTO evidence_fts(rowid,canonical_id,available_text) VALUES(new.row_id,new.canonical_id,new.available_text); END;
CREATE TRIGGER evidence_message_update AFTER UPDATE ON evidence_messages BEGIN
 DELETE FROM evidence_fts WHERE rowid=old.row_id;
 INSERT INTO evidence_fts(rowid,canonical_id,available_text)
 SELECT new.row_id,new.canonical_id,new.available_text WHERE new.index_status='indexed';
END;
CREATE TRIGGER evidence_message_delete AFTER DELETE ON evidence_messages BEGIN
 DELETE FROM evidence_fts WHERE rowid=old.row_id;
END;
CREATE INDEX evidence_observations_identity ON evidence_observations(canonical_id,batch_id);
CREATE INDEX evidence_messages_conversation ON evidence_messages(conversation_id);
