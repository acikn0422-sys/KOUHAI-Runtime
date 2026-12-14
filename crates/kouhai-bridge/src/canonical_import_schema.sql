CREATE TABLE ci_batches(
 batch_id TEXT PRIMARY KEY, source_sha TEXT NOT NULL, manifest_sha TEXT NOT NULL,
 plan TEXT NOT NULL, state TEXT NOT NULL CHECK(state IN ('staging','prepared','committing','committed','aborted')),
 attempt_id TEXT NOT NULL, finalized INTEGER NOT NULL DEFAULT 0 CHECK(finalized IN (0,1)),
 recovered INTEGER NOT NULL DEFAULT 0 CHECK(recovered IN (0,1))
) STRICT;
CREATE TABLE ci_records(
 canonical_id TEXT PRIMARY KEY, content_sha TEXT NOT NULL,
 first_batch TEXT NOT NULL REFERENCES ci_batches(batch_id)
) STRICT;
CREATE TABLE ci_observations(
 batch_id TEXT NOT NULL REFERENCES ci_batches(batch_id), record_index INTEGER NOT NULL,
 canonical_id TEXT NOT NULL REFERENCES ci_records(canonical_id),
 conversation_id TEXT NOT NULL, event_index INTEGER NOT NULL, node_index INTEGER NOT NULL,
 version_sha TEXT NOT NULL, source_start INTEGER NOT NULL, source_end INTEGER NOT NULL,
 PRIMARY KEY(batch_id,record_index)
) STRICT;
CREATE TABLE ci_attempts(
 attempt_id TEXT PRIMARY KEY, batch_id TEXT, status TEXT NOT NULL, report TEXT NOT NULL
) STRICT;
CREATE TABLE ci_quarantine(
 attempt_id TEXT PRIMARY KEY REFERENCES ci_attempts(attempt_id), source_sha TEXT NOT NULL,
 raw BLOB NOT NULL, details TEXT NOT NULL
) STRICT;

-- Only exact, explicitly selected empty objects; committed atomically with accepted records.
CREATE TABLE ci_entry_quarantine(
 batch_id TEXT NOT NULL REFERENCES ci_batches(batch_id), event_index INTEGER NOT NULL,
 source_sha TEXT NOT NULL, source_start INTEGER NOT NULL, source_end INTEGER NOT NULL,
 entry_sha TEXT NOT NULL, reason TEXT NOT NULL, raw BLOB NOT NULL,
 PRIMARY KEY(batch_id,event_index)
) STRICT;

CREATE INDEX ci_observations_identity ON ci_observations(canonical_id,batch_id);
