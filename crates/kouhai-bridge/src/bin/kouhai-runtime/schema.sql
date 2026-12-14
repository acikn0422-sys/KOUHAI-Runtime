PRAGMA application_id=1263022676;
PRAGMA user_version=1;
CREATE TABLE session(
 id TEXT PRIMARY KEY CHECK(id='main'), created TEXT NOT NULL, prefs TEXT NOT NULL
) STRICT;
CREATE TABLE messages(
 seq INTEGER PRIMARY KEY CHECK(seq BETWEEN 1 AND 9007199254740991),
 id TEXT UNIQUE NOT NULL, session_id TEXT NOT NULL REFERENCES session(id),
 origin TEXT NOT NULL CHECK(origin IN ('USER','REACTIVE','PROACTIVE')),
 cause TEXT NOT NULL, created TEXT NOT NULL, content TEXT NOT NULL,
 provider TEXT NOT NULL DEFAULT 'TEST' CHECK(provider='TEST'),
 lifecycle TEXT NOT NULL DEFAULT 'COMMITTED' CHECK(lifecycle='COMMITTED'),
 UNIQUE(session_id,origin,cause)
) STRICT;
-- The accepted operation doubles as the request ledger. Compare the original USER bytes.
CREATE TABLE operations(
 id TEXT PRIMARY KEY, user_id TEXT UNIQUE NOT NULL REFERENCES messages(id),
 reply_id TEXT UNIQUE NOT NULL, state TEXT NOT NULL CHECK(state IN
 ('ACCEPTED','GENERATING','COMMITTED','FAILED','UNKNOWN')), code TEXT
) STRICT;
-- Immutable outbox. Every COMMIT points to exactly one immutable message.
-- History reads those joins. Delivery and failure never advance message seq.
CREATE TABLE events(
 event_seq INTEGER PRIMARY KEY CHECK(event_seq BETWEEN 1 AND 9007199254740991),
 id TEXT UNIQUE NOT NULL, at TEXT NOT NULL, kind TEXT NOT NULL,
 cause TEXT NOT NULL, message_id TEXT NOT NULL, reason TEXT NOT NULL,
 UNIQUE(kind,message_id)
) STRICT;
CREATE TABLE delivery(
 id TEXT NOT NULL REFERENCES messages(id), channel TEXT NOT NULL CHECK(channel='DESKTOP'),
 updated TEXT NOT NULL, PRIMARY KEY(id,channel)
) STRICT;
