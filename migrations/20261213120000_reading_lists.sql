-- Per-user reading lists: an ordered set of book items (chapters/volumes),
-- possibly drawn from many different books or book series. Kept apart from
-- `playlists` because members are read in the reader, never played.
CREATE TABLE IF NOT EXISTS reading_lists (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name       TEXT NOT NULL,
    created_at DATETIME DEFAULT CURRENT_TIMESTAMP
);

CREATE INDEX IF NOT EXISTS idx_reading_lists_user ON reading_lists(user_id);

CREATE TABLE IF NOT EXISTS reading_list_items (
    reading_list_id INTEGER NOT NULL REFERENCES reading_lists(id) ON DELETE CASCADE,
    item_id         INTEGER NOT NULL REFERENCES media_items(id) ON DELETE CASCADE,
    position        INTEGER NOT NULL DEFAULT 0,
    added_at        DATETIME DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY (reading_list_id, item_id)
);

CREATE INDEX IF NOT EXISTS idx_reading_list_items_pos ON reading_list_items(reading_list_id, position);
