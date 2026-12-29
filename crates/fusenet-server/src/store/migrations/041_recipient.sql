-- Older unsent messages have no known recipient. Leave delivery history
-- readable and let the sender retire unbound messages on its first pass.
ALTER TABLE notice_message ADD COLUMN recipient BLOB
  CHECK (recipient IS NULL OR (typeof(recipient) = 'blob' AND length(recipient) = 32));

-- Each subscription starts after the last event already on disk. The event's
-- AUTOINCREMENT id, unlike a timestamp, distinguishes edits in the same second.
CREATE TABLE notice_subscription (
    destination TEXT NOT NULL,
    kind TEXT NOT NULL,
    recipient BLOB NOT NULL CHECK (typeof(recipient) = 'blob' AND length(recipient) = 32),
    after_event INTEGER NOT NULL,
    PRIMARY KEY (destination, kind)
);
