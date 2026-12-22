-- Notifications (docs/features/plan.md). An event is what happened, as data, and is written in the
-- commit that made it happen. Once its window is over, the events of one topic are joined and
-- become one message for each destination that wants them. A message is there until it was sent
-- or was given up, so neither is lost to a restart.

CREATE TABLE notice_event (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  topic        TEXT NOT NULL,        -- what it is about: events of one topic join
  data         TEXT NOT NULL,        -- the event as JSON (domain::notice::Event)
  at           INTEGER NOT NULL,
  routed       INTEGER,              -- NULL until it became messages, or was found to be no news
  told         INTEGER NOT NULL DEFAULT 0 CHECK (told IN (0, 1))  -- 1 for the one messages were made of
);

CREATE INDEX notice_event_waiting ON notice_event (id) WHERE routed IS NULL;
CREATE INDEX notice_event_told ON notice_event (topic, id) WHERE told = 1;

CREATE TABLE notice_message (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  destination  TEXT NOT NULL,        -- the name of its [[notify]]
  data         TEXT NOT NULL,        -- the joined event
  at           INTEGER NOT NULL,     -- when what it tells of happened
  due          INTEGER NOT NULL,     -- it is not sent before this
  tries        INTEGER NOT NULL DEFAULT 0,  -- counted before each send, so that a crash counts
  ended        INTEGER,              -- NULL while it waits
  error        TEXT,                 -- why it was given up; NULL once it was sent
  CHECK (error IS NULL OR ended IS NOT NULL)
);

CREATE INDEX notice_message_due ON notice_message (due, id) WHERE ended IS NULL;
CREATE INDEX notice_message_last ON notice_message (destination, id) WHERE ended IS NOT NULL;
