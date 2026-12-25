-- Quota checks run every five seconds across all providers for a bounded range of UTC days.
CREATE INDEX server_day_period ON server_day(day, server);
