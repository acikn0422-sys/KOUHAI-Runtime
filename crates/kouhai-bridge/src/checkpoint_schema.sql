CREATE TABLE checkpoint_revisions(
 checkpoint_key TEXT NOT NULL, revision INTEGER NOT NULL CHECK(revision>0),
 record_json TEXT NOT NULL, record_sha TEXT NOT NULL, artifact_sha TEXT NOT NULL,
 PRIMARY KEY(checkpoint_key,revision)
) STRICT;
CREATE TABLE checkpoint_sources(
 checkpoint_key TEXT NOT NULL, revision INTEGER NOT NULL, raw_sha TEXT NOT NULL REFERENCES snapshots(raw_sha),
 PRIMARY KEY(checkpoint_key,revision,raw_sha),
 FOREIGN KEY(checkpoint_key,revision) REFERENCES checkpoint_revisions(checkpoint_key,revision) ON DELETE CASCADE
) STRICT;
-- A forgotten source removes the entire dependent lineage, including saved annotations.
CREATE TRIGGER checkpoint_forget BEFORE DELETE ON snapshots BEGIN
 DELETE FROM checkpoint_revisions WHERE checkpoint_key IN
 (SELECT checkpoint_key FROM checkpoint_sources WHERE raw_sha=OLD.raw_sha);
END;
