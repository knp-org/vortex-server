-- Filesystem modification time of each photo, for "last modified" sorting in
-- gallery views. Filled by the scanner (and backfilled for existing photos on
-- the next scan); stored as "YYYY-MM-DD HH:MM:SS" UTC so it sorts as text.
ALTER TABLE images ADD COLUMN file_modified_at TEXT;
