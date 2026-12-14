-- Applied atomically by the Rust migration runner. No private data in this file.
CREATE TABLE sources (
 id TEXT PRIMARY KEY NOT NULL,
 uri TEXT NOT NULL CHECK(length(uri)>0),
 sha256 TEXT NOT NULL CHECK(length(sha256)=64 AND sha256 NOT GLOB '*[^0-9a-f]*'),
 coverage TEXT NOT NULL CHECK(coverage IN ('complete','partial','synthetic')),
 UNIQUE(uri,sha256)
) STRICT;
CREATE TABLE memories (
 row_id INTEGER PRIMARY KEY,
 id TEXT NOT NULL UNIQUE,
 claim TEXT NOT NULL CHECK(length(trim(claim))>0),
 source_id TEXT NOT NULL REFERENCES sources(id),
 locator TEXT NOT NULL CHECK(length(locator)>0),
 evidence TEXT NOT NULL CHECK(evidence IN ('observed','inferred','confirmed')),
 sensitivity TEXT NOT NULL CHECK(sensitivity IN ('public','personal','private')),
 state TEXT NOT NULL DEFAULT 'candidate' CHECK(state IN ('candidate','active','revoked','superseded')),
 consent TEXT NOT NULL DEFAULT 'pending' CHECK(consent IN ('pending','granted','withdrawn')),
 context_mode TEXT NOT NULL DEFAULT 'never' CHECK(context_mode IN ('never','default','explicit')),
 confirmation_source TEXT REFERENCES sources(id),
 confirmation_locator TEXT,
 valid_until INTEGER,
 revision INTEGER NOT NULL DEFAULT 1 CHECK(revision>0),
 supersedes TEXT REFERENCES memories(id),
 CHECK(state!='active' OR (evidence='confirmed' AND consent='granted' AND confirmation_source IS NOT NULL AND confirmation_locator IS NOT NULL AND length(confirmation_locator)>0)),
 CHECK(context_mode!='default' OR sensitivity='public'),
 CHECK(state='active' OR context_mode='never'),
 CHECK(state!='revoked' OR consent='withdrawn')
) STRICT;
-- Payload-free audit: no claim or source quote is duplicated here.
CREATE TABLE events (
 sequence INTEGER PRIMARY KEY,
 id TEXT NOT NULL UNIQUE,
 memory_id TEXT NOT NULL,
 kind TEXT NOT NULL CHECK(kind IN ('proposed','approved','revoked','superseded','purged')),
 revision INTEGER NOT NULL,
 at INTEGER NOT NULL DEFAULT(unixepoch())
) STRICT;
CREATE VIRTUAL TABLE memory_fts USING fts5(memory_id UNINDEXED, claim, tokenize='trigram case_sensitive 1');
CREATE TRIGGER memory_insert AFTER INSERT ON memories
WHEN new.state='active' AND new.consent='granted'
BEGIN INSERT INTO memory_fts(rowid,memory_id,claim) VALUES(new.row_id,new.id,new.claim); END;
CREATE TRIGGER memory_update AFTER UPDATE ON memories BEGIN
 DELETE FROM memory_fts WHERE rowid=old.row_id;
 INSERT INTO memory_fts(rowid,memory_id,claim)
 SELECT new.row_id,new.id,new.claim WHERE new.state='active' AND new.consent='granted';
END;
CREATE TRIGGER memory_delete AFTER DELETE ON memories BEGIN
 DELETE FROM memory_fts WHERE rowid=old.row_id;
END;
CREATE INDEX memories_source ON memories(source_id);
CREATE INDEX events_memory ON events(memory_id,sequence);
