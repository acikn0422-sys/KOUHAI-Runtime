CREATE TABLE review_candidates(
 id TEXT PRIMARY KEY,pkey TEXT NOT NULL UNIQUE,slot_sha TEXT NOT NULL,
 proposal TEXT NOT NULL,raw_sha TEXT NOT NULL,pointer TEXT NOT NULL,
 state TEXT NOT NULL CHECK(state IN ('candidate','disputed','active','revoked')),
 revision INTEGER NOT NULL CHECK(revision>0),consent TEXT NOT NULL DEFAULT 'pending' CHECK(consent IN ('pending','granted','withdrawn')),
 context_mode TEXT NOT NULL DEFAULT 'never' CHECK(context_mode IN ('never','explicit')),
 confirmation_id TEXT,
 FOREIGN KEY(raw_sha,pointer) REFERENCES message_refs(raw_sha,pointer) ON DELETE CASCADE,
 CHECK(state!='active' OR (consent='granted' AND context_mode='explicit' AND confirmation_id IS NOT NULL)),
 CHECK(state='active' OR context_mode='never'),
 CHECK(state!='revoked' OR consent='withdrawn')
) STRICT;
CREATE INDEX review_slot ON review_candidates(slot_sha,state);
CREATE TABLE review_sessions(
 token TEXT PRIMARY KEY,candidate_id TEXT NOT NULL UNIQUE REFERENCES review_candidates(id) ON DELETE CASCADE,
 revision INTEGER NOT NULL,bundle_sha TEXT NOT NULL,expires_at INTEGER NOT NULL,consumed INTEGER NOT NULL DEFAULT 0 CHECK(consumed IN (0,1))
) STRICT;
CREATE TABLE review_confirmations(
 id TEXT PRIMARY KEY,candidate_id TEXT NOT NULL REFERENCES review_candidates(id) ON DELETE CASCADE,
 decision_json TEXT NOT NULL,sha256 TEXT NOT NULL
) STRICT;
CREATE TABLE review_events(
 sequence INTEGER PRIMARY KEY,id TEXT NOT NULL UNIQUE,candidate_id TEXT NOT NULL REFERENCES review_candidates(id) ON DELETE CASCADE,
 operation TEXT NOT NULL CHECK(operation IN ('proposed','disputed','confirmed','revoked')),
 revision INTEGER NOT NULL,recorded_at INTEGER NOT NULL DEFAULT(unixepoch())
) STRICT;
