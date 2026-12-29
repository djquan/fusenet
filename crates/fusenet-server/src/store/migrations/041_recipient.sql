-- Older unsent messages have no known recipient. Leave delivery history
-- readable and let the sender retire unbound messages on its first pass.
ALTER TABLE notice_message ADD COLUMN recipient BLOB
  CHECK (recipient IS NULL OR (typeof(recipient) = 'blob' AND length(recipient) = 32));
