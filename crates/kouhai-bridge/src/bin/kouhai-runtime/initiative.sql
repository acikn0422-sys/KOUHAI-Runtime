-- Additive to schema v1. No proposal text, prompt, credentials or raw historical excerpts.
CREATE TABLE IF NOT EXISTS context_trace(
 request_id TEXT PRIMARY KEY, intent TEXT NOT NULL, seq INTEGER NOT NULL,
 sha256 TEXT NOT NULL, summary TEXT NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS scheduler(
 singleton INTEGER PRIMARY KEY CHECK(singleton=1), next_at INTEGER, high INTEGER NOT NULL,
 period INTEGER NOT NULL, last_seq INTEGER NOT NULL, checks INTEGER NOT NULL
) STRICT;
INSERT OR IGNORE INTO scheduler VALUES(1,NULL,0,0,0,0);
CREATE TABLE IF NOT EXISTS opportunity(
 id TEXT PRIMARY KEY, trigger_key TEXT UNIQUE NOT NULL,
 trigger TEXT NOT NULL CHECK(trigger IN ('CONTEXTUAL','SPONTANEOUS')),
 source TEXT NOT NULL, session_id TEXT NOT NULL CHECK(session_id='main'),
 created INTEGER NOT NULL, eligible INTEGER NOT NULL, expires INTEGER NOT NULL,
 evidence TEXT REFERENCES messages(id), snapshot INTEGER NOT NULL, revision INTEGER NOT NULL,
 attempt INTEGER NOT NULL CHECK(attempt BETWEEN 0 AND 2), state TEXT NOT NULL,
 reason TEXT NOT NULL, message_id TEXT UNIQUE REFERENCES messages(id), delivery_at INTEGER,
 notification TEXT, CHECK(expires>created),CHECK(eligible<expires)
) STRICT;
CREATE INDEX IF NOT EXISTS opportunity_due ON opportunity(state,eligible);
CREATE TABLE IF NOT EXISTS decision_attempt(
 opportunity_id TEXT NOT NULL REFERENCES opportunity(id), attempt INTEGER NOT NULL,
 request_id TEXT UNIQUE NOT NULL, at INTEGER NOT NULL, zone TEXT NOT NULL,
 snapshot INTEGER NOT NULL, revision INTEGER NOT NULL, gate TEXT NOT NULL,
 provider TEXT NOT NULL CHECK(provider='TEST'), domain TEXT NOT NULL CHECK(domain='DRY_RUN'),
 context_sha256 TEXT, request_sha256 TEXT, reserved_at INTEGER, budget_before INTEGER, budget_after INTEGER,
 decision TEXT, reason TEXT, final_policy TEXT, outcome TEXT NOT NULL,
 provider_usage TEXT NOT NULL DEFAULT 'TEST_NO_USAGE', real_attempts INTEGER NOT NULL DEFAULT 0 CHECK(real_attempts=0),
 PRIMARY KEY(opportunity_id,attempt)
) STRICT;
CREATE INDEX IF NOT EXISTS attempts_at ON decision_attempt(reserved_at);
CREATE INDEX IF NOT EXISTS sent_at ON opportunity(delivery_at);
