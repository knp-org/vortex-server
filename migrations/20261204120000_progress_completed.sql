-- Explicit "finished" marker for per-user progress.
--
-- Set when a user marks an item watched/read by hand. Rails ("Continue Watching",
-- "Continue Reading") skip completed rows, and read-status badges treat them as
-- finished even when the stored position is short of the end. Recording new
-- progress clears it again (the user has started the item over).
ALTER TABLE user_media_progress ADD COLUMN completed_at DATETIME;
