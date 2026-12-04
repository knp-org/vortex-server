//! Progress Service
//!
//! Owns reads/writes for per-user playback/reading progress
//! (`user_media_progress`), including the "continue watching" rail.

use sqlx::SqlitePool;
use crate::error::AppError;

/// A row backing the "continue watching" rail. The handler shapes this into the
/// public response (adding the stream URL).
#[derive(sqlx::FromRow)]
pub struct ContinueWatchingRow {
    pub id: i64,
    pub item_type: String,
    pub title: Option<String>,
    pub poster_url: Option<String>,
    pub position: i64,
    pub total_duration: i64,
    pub reading_style: Option<String>,
    /// Opaque per-format resume locator (EPUB CFI); `None` for paged formats.
    pub location: Option<String>,
}

/// Which in-progress items a "continue" rail shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ContinueKind {
    /// Movies and TV episodes (the home screen's "Continue Watching").
    #[default]
    Watching,
    /// Books (the Books library's "Continue Reading").
    Reading,
}

impl ContinueKind {
    /// The `media_items.item_type` values this rail includes.
    fn item_types(self) -> &'static [&'static str] {
        match self {
            ContinueKind::Watching => &["movie", "episode"],
            ContinueKind::Reading => &["book"],
        }
    }
}

/// Read/watch state of one item for the per-user status badges.
#[derive(Debug, sqlx::FromRow)]
pub struct ProgressStatus {
    pub item_id: i64,
    pub position: i64,
    pub total_duration: i64,
    /// Marked finished by hand, or progress reached 95% of a known length.
    pub completed: bool,
}

/// A user's stored progress for one item.
#[derive(Debug, Default, sqlx::FromRow)]
pub struct ItemProgress {
    /// Seconds for video; page index for CBZ/PDF; percent (0-100, with `total_duration` 100) for EPUB.
    pub position: i64,
    /// Total seconds / pages; `0` when the client has not reported a length yet.
    pub total_duration: i64,
    pub reading_style: Option<String>,
    /// Opaque per-format resume locator (EPUB CFI); `None` for paged formats.
    pub location: Option<String>,
}

pub struct ProgressService {
    pool: SqlitePool,
}

impl ProgressService {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    /// Episodes carry their show's poster (falling back to the episode still), so
    /// every card in the rail is the same 2:3 poster shape without client lookups.
    ///
    /// In-progress items of `kind` for the user (optionally within one library):
    /// started but not yet effectively finished, excluding `other`-type
    /// libraries, most-recent first.
    ///
    /// Books are gated differently from video: a reader's `position` is a page
    /// index (CBZ/PDF) or percent of the book (EPUB), so the 10-second "did they
    /// really start it" threshold would hide the first pages, and an EPUB whose
    /// length the client has not reported yet has `total_duration = 0`. A book's
    /// position is compared as `position + 1` because a page index is 0-based:
    /// the last page of a 10-page PDF is index 9, which must count as finished.
    pub async fn continue_watching(
        &self,
        user_id: i64,
        kind: ContinueKind,
        library_id: Option<i64>,
    ) -> Result<Vec<ContinueWatchingRow>, AppError> {
        let types = kind.item_types();
        let placeholders = vec!["?"; types.len()].join(", ");
        let sql = format!(
            "SELECT mi.id, mi.item_type,
                    COALESCE(mv.title, e.title, mvd.title, b.title) AS title,
                    COALESCE(mv.poster_url, sr.poster_url, e.still_url, mvd.poster_url, b.poster_url) AS poster_url,
                    p.position, p.total_duration, p.reading_style, p.location
             FROM user_media_progress p
             JOIN media_items mi ON mi.id = p.item_id
             JOIN libraries l ON l.id = mi.library_id AND l.library_type != 'other'
             LEFT JOIN movies mv ON mv.item_id = mi.id
             LEFT JOIN episodes e ON e.item_id = mi.id
             LEFT JOIN seasons s ON s.id = e.season_id
             LEFT JOIN series sr ON sr.id = s.series_id
             LEFT JOIN music_videos mvd ON mvd.item_id = mi.id
             LEFT JOIN books b ON b.item_id = mi.id
             WHERE p.user_id = ?
               AND p.completed_at IS NULL
               AND mi.item_type IN ({placeholders})
               AND (? IS NULL OR mi.library_id = ?)
               AND CASE WHEN mi.item_type = 'book'
                        THEN p.position > 0
                             AND (p.total_duration <= 0 OR (p.position + 1) < (p.total_duration * 0.95))
                        ELSE p.position > 10 AND p.position < (p.total_duration * 0.95)
                   END
             ORDER BY p.last_watched DESC LIMIT 10"
        );
        let mut query = sqlx::query_as::<_, ContinueWatchingRow>(&sql).bind(user_id);
        for t in types {
            query = query.bind(*t);
        }
        Ok(query
            .bind(library_id)
            .bind(library_id)
            .fetch_all(&self.pool)
            .await?)
    }

    /// Upsert a user's progress for an item. A `None` reading_style or `location`
    /// preserves any previously stored value.
    pub async fn update(
        &self,
        user_id: i64,
        item_id: i64,
        position: i64,
        total_duration: i64,
        reading_style: Option<&str>,
        location: Option<&str>,
    ) -> Result<(), AppError> {
        sqlx::query(
            "INSERT INTO user_media_progress (user_id, item_id, position, total_duration, reading_style, location, last_watched)
             VALUES (?, ?, ?, ?, ?, ?, CURRENT_TIMESTAMP)
             ON CONFLICT(user_id, item_id) DO UPDATE SET
                position = excluded.position,
                total_duration = excluded.total_duration,
                reading_style = COALESCE(excluded.reading_style, user_media_progress.reading_style),
                location = COALESCE(excluded.location, user_media_progress.location),
                -- Moving to a new position means the item is being watched/read
                -- again; merely reopening it at the same spot keeps it finished.
                completed_at = CASE WHEN excluded.position != user_media_progress.position
                                    THEN NULL ELSE user_media_progress.completed_at END,
                last_watched = CURRENT_TIMESTAMP"
        )
        .bind(user_id)
        .bind(item_id)
        .bind(position)
        .bind(total_duration)
        .bind(reading_style)
        .bind(location)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Mark an item finished for the user ("Mark as watched/read"): it leaves the
    /// continue rails and shows as finished. Keeps any stored position.
    pub async fn mark_completed(&self, user_id: i64, item_id: i64) -> Result<(), AppError> {
        let exists: Option<i64> = sqlx::query_scalar("SELECT id FROM media_items WHERE id = ?")
            .bind(item_id)
            .fetch_optional(&self.pool)
            .await?;
        if exists.is_none() {
            return Err(AppError::MediaNotFound(item_id));
        }
        sqlx::query(
            "INSERT INTO user_media_progress (user_id, item_id, position, total_duration, completed_at, last_watched)
             VALUES (?, ?, 0, 0, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)
             ON CONFLICT(user_id, item_id) DO UPDATE SET completed_at = CURRENT_TIMESTAMP"
        )
        .bind(user_id)
        .bind(item_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Forget the user's progress on an item ("Remove from Continue…" / "Mark as
    /// unwatched/unread"). Idempotent.
    pub async fn clear(&self, user_id: i64, item_id: i64) -> Result<(), AppError> {
        sqlx::query("DELETE FROM user_media_progress WHERE user_id = ? AND item_id = ?")
            .bind(user_id)
            .bind(item_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The user's read/watch state for every item they have touched in a library.
    /// Items with no row are unstarted, so clients treat "absent" as unread.
    pub async fn library_status(&self, user_id: i64, library_id: i64) -> Result<Vec<ProgressStatus>, AppError> {
        Ok(sqlx::query_as::<_, ProgressStatus>(
            "SELECT p.item_id, p.position, p.total_duration,
                    (p.completed_at IS NOT NULL
                     OR (p.total_duration > 0 AND
                         (p.position + CASE WHEN mi.item_type = 'book' THEN 1 ELSE 0 END) * 100
                           >= p.total_duration * 95)) AS completed
             FROM user_media_progress p
             JOIN media_items mi ON mi.id = p.item_id
             WHERE p.user_id = ? AND mi.library_id = ?"
        )
        .bind(user_id)
        .bind(library_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Where this user should resume a video, in seconds: their saved position,
    /// unless it is too early to count as started (≤ 10s) or effectively finished
    /// (≥ 95%), in which case playback starts from the top.
    pub async fn resume_position(&self, user_id: i64, item_id: i64) -> Result<Option<i64>, AppError> {
        let p = self.get(user_id, item_id).await?;
        let finished = p.total_duration > 0 && p.position * 100 >= p.total_duration * 95;
        Ok((p.position > 10 && !finished).then_some(p.position))
    }

    /// A user's stored progress for an item, or a zeroed record when none exists.
    pub async fn get(&self, user_id: i64, item_id: i64) -> Result<ItemProgress, AppError> {
        let row: Option<ItemProgress> = sqlx::query_as(
            "SELECT position, total_duration, reading_style, location \
             FROM user_media_progress WHERE user_id = ? AND item_id = ?"
        )
        .bind(user_id)
        .bind(item_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{seed_book, seed_library, seed_movie, seed_user, test_pool};

    /// EPUB resume: the CFI round-trips, and a later update that omits it (e.g. a
    /// page-count correction) keeps the stored locator rather than wiping it.
    #[tokio::test]
    async fn epub_location_round_trips_and_is_preserved_when_omitted() {
        let pool = test_pool().await;
        let user = seed_user(&pool, "reader").await;
        let lib = seed_library(&pool, "Books", "books").await;
        let book = seed_book(&pool, lib, "/data/dune.epub", "Dune").await;
        let svc = ProgressService::new(pool);

        let cfi = "epubcfi(/6/14[chap05ref]!/4[body01]/10[para05]/3:10)";
        svc.update(user, book, 32, 100, Some("paginated"), Some(cfi)).await.unwrap();

        let p = svc.get(user, book).await.unwrap();
        assert_eq!(p.location.as_deref(), Some(cfi));
        assert_eq!(p.position, 32);
        assert_eq!(p.total_duration, 100);

        svc.update(user, book, 33, 100, None, None).await.unwrap();
        let p = svc.get(user, book).await.unwrap();
        assert_eq!(p.location.as_deref(), Some(cfi), "location must survive an update that omits it");
        assert_eq!(p.reading_style.as_deref(), Some("paginated"));
        assert_eq!(p.position, 33);
    }

    #[tokio::test]
    async fn unread_book_has_zeroed_progress() {
        let pool = test_pool().await;
        let user = seed_user(&pool, "reader").await;
        let lib = seed_library(&pool, "Books", "books").await;
        let book = seed_book(&pool, lib, "/data/dune.epub", "Dune").await;

        let p = ProgressService::new(pool).get(user, book).await.unwrap();
        assert_eq!(p.position, 0);
        assert_eq!(p.location, None);
    }

    /// A barely-started book belongs in the rail even though the same numbers on a
    /// video would be below the 10-second "did they really start it" threshold,
    /// and an EPUB of not-yet-known length (`total_duration = 0`) still qualifies.
    #[tokio::test]
    async fn barely_started_book_is_in_the_rail_but_a_barely_started_video_is_not() {
        let pool = test_pool().await;
        let user = seed_user(&pool, "reader").await;
        let books_lib = seed_library(&pool, "Books", "books").await;
        let movies_lib = seed_library(&pool, "Movies", "movies").await;
        let paged = seed_book(&pool, books_lib, "/data/akira.cbz", "Akira").await;
        let unsized_epub = seed_book(&pool, books_lib, "/data/dune.epub", "Dune").await;
        let movie = seed_movie(&pool, movies_lib, "/data/heat.mkv", "Heat").await;
        let svc = ProgressService::new(pool);

        svc.update(user, paged, 2, 180, None, None).await.unwrap();
        svc.update(user, unsized_epub, 40, 0, None, Some("epubcfi(/6/4!/2)")).await.unwrap();
        svc.update(user, movie, 5, 7200, None, None).await.unwrap();

        let rows = svc.continue_watching(user, ContinueKind::Reading, None).await.unwrap();
        let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
        assert!(ids.contains(&paged));
        assert!(ids.contains(&unsized_epub), "an EPUB of unknown length should still resume");

        let watching = svc.continue_watching(user, ContinueKind::Watching, None).await.unwrap();
        assert!(!watching.iter().any(|r| r.id == movie), "5s into a film is not 'continue watching'");

        // Books carry their own title/poster and locator through the rail.
        let epub_row = rows.iter().find(|r| r.id == unsized_epub).unwrap();
        assert_eq!(epub_row.title.as_deref(), Some("Dune"));
        assert_eq!(epub_row.item_type, "book");
        assert_eq!(epub_row.location.as_deref(), Some("epubcfi(/6/4!/2)"));
    }

    #[tokio::test]
    async fn finished_book_drops_out_of_the_rail() {
        let pool = test_pool().await;
        let user = seed_user(&pool, "reader").await;
        let lib = seed_library(&pool, "Books", "books").await;
        let book = seed_book(&pool, lib, "/data/dune.epub", "Dune").await;
        let svc = ProgressService::new(pool);

        svc.update(user, book, 99, 100, None, None).await.unwrap();
        assert!(svc.continue_watching(user, ContinueKind::Reading, None).await.unwrap().is_empty());
    }

    /// Books never appear in "Continue Watching", videos never in "Continue
    /// Reading", and the reading rail can be scoped to one Books library.
    #[tokio::test]
    async fn rails_are_split_by_kind_and_scoped_by_library() {
        let pool = test_pool().await;
        let user = seed_user(&pool, "viewer").await;
        let books_a = seed_library(&pool, "Books A", "books").await;
        let books_b = seed_library(&pool, "Books B", "books").await;
        let movies_lib = seed_library(&pool, "Movies", "movies").await;
        let book_a = seed_book(&pool, books_a, "/data/a.pdf", "A").await;
        let book_b = seed_book(&pool, books_b, "/data/b.pdf", "B").await;
        let movie = seed_movie(&pool, movies_lib, "/data/heat.mkv", "Heat").await;
        let svc = ProgressService::new(pool);

        svc.update(user, book_a, 12, 300, None, None).await.unwrap();
        svc.update(user, book_b, 4, 100, None, None).await.unwrap();
        svc.update(user, movie, 600, 7200, None, None).await.unwrap();

        let watching: Vec<i64> = svc.continue_watching(user, ContinueKind::Watching, None)
            .await.unwrap().iter().map(|r| r.id).collect();
        assert_eq!(watching, vec![movie]);

        let mut reading: Vec<i64> = svc.continue_watching(user, ContinueKind::Reading, None)
            .await.unwrap().iter().map(|r| r.id).collect();
        reading.sort();
        let mut expected = vec![book_a, book_b];
        expected.sort();
        assert_eq!(reading, expected);

        let scoped: Vec<i64> = svc.continue_watching(user, ContinueKind::Reading, Some(books_a))
            .await.unwrap().iter().map(|r| r.id).collect();
        assert_eq!(scoped, vec![book_a]);
    }

    /// Stream resume honours the user's own saved position, skips the opening
    /// seconds and a finished film, and is per-user.
    #[tokio::test]
    async fn resume_position_is_per_user_and_skips_barely_started_or_finished() {
        let pool = test_pool().await;
        let alice = seed_user(&pool, "alice").await;
        let bob = seed_user(&pool, "bob").await;
        let lib = seed_library(&pool, "Movies", "movies").await;
        let movie = seed_movie(&pool, lib, "/data/heat.mkv", "Heat").await;
        let svc = ProgressService::new(pool);

        assert_eq!(svc.resume_position(alice, movie).await.unwrap(), None);

        svc.update(alice, movie, 1800, 7200, None, None).await.unwrap();
        assert_eq!(svc.resume_position(alice, movie).await.unwrap(), Some(1800));
        assert_eq!(svc.resume_position(bob, movie).await.unwrap(), None, "progress is per-user");

        svc.update(alice, movie, 5, 7200, None, None).await.unwrap();
        assert_eq!(svc.resume_position(alice, movie).await.unwrap(), None);

        svc.update(alice, movie, 7000, 7200, None, None).await.unwrap();
        assert_eq!(svc.resume_position(alice, movie).await.unwrap(), None);
    }

    /// An episode in "Continue Watching" shows its series poster, not its 16:9 still.
    #[tokio::test]
    async fn episode_in_the_rail_uses_the_series_poster() {
        let pool = test_pool().await;
        let user = seed_user(&pool, "viewer").await;
        let lib = seed_library(&pool, "TV", "tv_shows").await;
        let series_id = sqlx::query("INSERT INTO series (library_id, name, poster_url) VALUES (?, 'Dark', 'poster.jpg')")
            .bind(lib).execute(&pool).await.unwrap().last_insert_rowid();
        let season_id = sqlx::query("INSERT INTO seasons (series_id, season_number) VALUES (?, 1)")
            .bind(series_id).execute(&pool).await.unwrap().last_insert_rowid();
        let ep = crate::test_support::seed_item(&pool, lib, "episode", "/data/dark/s01e01.mkv").await;
        sqlx::query("INSERT INTO episodes (item_id, season_id, episode_number, title, still_url) VALUES (?, ?, 1, 'Secrets', 'still.jpg')")
            .bind(ep).bind(season_id).execute(&pool).await.unwrap();
        let svc = ProgressService::new(pool);

        svc.update(user, ep, 600, 3000, None, None).await.unwrap();
        let rows = svc.continue_watching(user, ContinueKind::Watching, None).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title.as_deref(), Some("Secrets"));
        assert_eq!(rows[0].poster_url.as_deref(), Some("poster.jpg"));
    }

    /// "Mark as read" takes a half-read book out of the rail and shows it as
    /// finished; reading it again puts it back; clearing forgets it entirely.
    #[tokio::test]
    async fn mark_completed_and_clear_drive_the_rail_and_status() {
        let pool = test_pool().await;
        let user = seed_user(&pool, "reader").await;
        let lib = seed_library(&pool, "Books", "books").await;
        let book = seed_book(&pool, lib, "/data/a.pdf", "A").await;
        let unopened = seed_book(&pool, lib, "/data/b.pdf", "B").await;
        let svc = ProgressService::new(pool);
        let in_rail = |rows: Vec<ContinueWatchingRow>| rows.iter().any(|r| r.id == book);

        svc.update(user, book, 40, 300, None, None).await.unwrap();
        assert!(in_rail(svc.continue_watching(user, ContinueKind::Reading, None).await.unwrap()));

        svc.mark_completed(user, book).await.unwrap();
        assert!(!in_rail(svc.continue_watching(user, ContinueKind::Reading, None).await.unwrap()));
        let status = svc.library_status(user, lib).await.unwrap();
        assert_eq!(status.len(), 1);
        assert!(status[0].completed);
        assert_eq!(status[0].position, 40, "marking finished keeps the stored position");

        // Never-opened items can be marked read too.
        svc.mark_completed(user, unopened).await.unwrap();
        assert_eq!(svc.library_status(user, lib).await.unwrap().iter().filter(|s| s.completed).count(), 2);

        svc.update(user, book, 41, 300, None, None).await.unwrap();
        assert!(in_rail(svc.continue_watching(user, ContinueKind::Reading, None).await.unwrap()), "re-reading resumes");

        svc.clear(user, book).await.unwrap();
        assert!(!in_rail(svc.continue_watching(user, ContinueKind::Reading, None).await.unwrap()));
        assert!(!svc.library_status(user, lib).await.unwrap().iter().any(|s| s.item_id == book));
    }

    /// A paged book's position is a 0-based page index, so reaching the last page
    /// of a short book (index 9 of 10) finishes it, even though 9/10 < 95%.
    #[tokio::test]
    async fn last_page_of_a_short_book_counts_as_finished() {
        let pool = test_pool().await;
        let user = seed_user(&pool, "reader").await;
        let lib = seed_library(&pool, "Books", "books").await;
        let book = seed_book(&pool, lib, "/data/short.pdf", "Short").await;
        let svc = ProgressService::new(pool);

        svc.update(user, book, 8, 10, None, None).await.unwrap();
        assert_eq!(svc.continue_watching(user, ContinueKind::Reading, None).await.unwrap().len(), 1);
        assert!(!svc.library_status(user, lib).await.unwrap()[0].completed);

        svc.update(user, book, 9, 10, None, None).await.unwrap();
        assert!(svc.continue_watching(user, ContinueKind::Reading, None).await.unwrap().is_empty());
        assert!(svc.library_status(user, lib).await.unwrap()[0].completed);
    }

    /// Reopening a finished book re-saves the same position; that must not undo
    /// "Mark as Read". Turning a page does.
    #[tokio::test]
    async fn reopening_at_the_same_position_keeps_it_finished() {
        let pool = test_pool().await;
        let user = seed_user(&pool, "reader").await;
        let lib = seed_library(&pool, "Books", "books").await;
        let book = seed_book(&pool, lib, "/data/a.pdf", "A").await;
        let svc = ProgressService::new(pool);

        svc.update(user, book, 40, 300, None, None).await.unwrap();
        svc.mark_completed(user, book).await.unwrap();
        svc.update(user, book, 40, 300, Some("paginated"), None).await.unwrap();
        assert!(svc.library_status(user, lib).await.unwrap()[0].completed);

        svc.update(user, book, 41, 300, None, None).await.unwrap();
        assert!(!svc.library_status(user, lib).await.unwrap()[0].completed);
    }

    #[tokio::test]
    async fn marking_a_missing_item_is_not_found() {
        let pool = test_pool().await;
        let user = seed_user(&pool, "reader").await;
        let err = ProgressService::new(pool).mark_completed(user, 9999).await.unwrap_err();
        assert!(matches!(err, AppError::MediaNotFound(9999)));
    }
}
