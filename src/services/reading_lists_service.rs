//! Reading Lists Service
//!
//! Owns reads/writes for per-user reading lists (`reading_lists`,
//! `reading_list_items`): ordered sets of book items that may span many books
//! or book series ("chapter 20 of A, then chapter 30 of B"). Only `book` items
//! are accepted — reading lists are opened in the reader, never a player.

use sqlx::SqlitePool;
use crate::error::AppError;
use crate::api::dtos::responses::{ReadingListDetail, ReadingListDto, ReadingListEntry};

pub struct ReadingListsService {
    pool: SqlitePool,
}

impl ReadingListsService {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    /// Ensure the list exists and belongs to the caller.
    pub async fn assert_owner(&self, list_id: i64, user_id: i64) -> Result<(), AppError> {
        let owner: Option<(i64,)> = sqlx::query_as("SELECT user_id FROM reading_lists WHERE id = ?")
            .bind(list_id)
            .fetch_optional(&self.pool)
            .await?;
        match owner {
            Some((uid,)) if uid == user_id => Ok(()),
            Some(_) => Err(AppError::Forbidden("Not your reading list".to_string())),
            None => Err(AppError::NotFound("Reading list not found".to_string())),
        }
    }

    pub async fn list(&self, user_id: i64) -> Result<Vec<ReadingListDto>, AppError> {
        Ok(sqlx::query_as::<_, ReadingListDto>(
            "SELECT r.id, r.name,
                    (SELECT COUNT(*) FROM reading_list_items i WHERE i.reading_list_id = r.id) AS item_count,
                    r.created_at
             FROM reading_lists r
             WHERE r.user_id = ?
             ORDER BY r.created_at DESC, r.id DESC"
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn create(&self, user_id: i64, name: &str) -> Result<ReadingListDto, AppError> {
        let name = validate_name(name)?;
        let id = sqlx::query("INSERT INTO reading_lists (user_id, name) VALUES (?, ?)")
            .bind(user_id)
            .bind(name)
            .execute(&self.pool)
            .await?
            .last_insert_rowid();

        Ok(sqlx::query_as::<_, ReadingListDto>(
            "SELECT id, name, 0 AS item_count, created_at FROM reading_lists WHERE id = ?"
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?)
    }

    pub async fn rename(&self, list_id: i64, name: &str) -> Result<(), AppError> {
        let name = validate_name(name)?;
        sqlx::query("UPDATE reading_lists SET name = ? WHERE id = ?")
            .bind(name)
            .bind(list_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn delete(&self, list_id: i64) -> Result<(), AppError> {
        sqlx::query("DELETE FROM reading_lists WHERE id = ?")
            .bind(list_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The list with its members in order, each carrying `user_id`'s progress.
    /// Caller must have passed [`Self::assert_owner`] first.
    pub async fn detail(&self, list_id: i64, user_id: i64) -> Result<ReadingListDetail, AppError> {
        let (name,): (String,) = sqlx::query_as("SELECT name FROM reading_lists WHERE id = ?")
            .bind(list_id)
            .fetch_one(&self.pool)
            .await?;

        // "Completed" mirrors `ProgressService::library_status` for books.
        let items = sqlx::query_as::<_, ReadingListEntry>(
            "SELECT ri.item_id, b.title, b.book_series_id, bs.name AS series_name,
                    b.chapter_number,
                    COALESCE(b.poster_url, bs.poster_url) AS poster_url,
                    b.page_count,
                    p.position, p.total_duration AS total,
                    COALESCE(p.completed_at IS NOT NULL
                             OR (p.total_duration > 0 AND (p.position + 1) * 100 >= p.total_duration * 95),
                             0) AS completed
             FROM reading_list_items ri
             JOIN books b ON b.item_id = ri.item_id
             LEFT JOIN book_series bs ON bs.id = b.book_series_id
             LEFT JOIN user_media_progress p ON p.item_id = ri.item_id AND p.user_id = ?
             WHERE ri.reading_list_id = ?
             ORDER BY ri.position, ri.added_at"
        )
        .bind(user_id)
        .bind(list_id)
        .fetch_all(&self.pool)
        .await?;

        Ok(ReadingListDetail { id: list_id, name, items })
    }

    /// Append a book item to the end of the list. Re-adding is a no-op.
    pub async fn add_item(&self, list_id: i64, item_id: i64) -> Result<(), AppError> {
        let item_type: Option<(String,)> = sqlx::query_as("SELECT item_type FROM media_items WHERE id = ?")
            .bind(item_id)
            .fetch_optional(&self.pool)
            .await?;
        let item_type = item_type.ok_or(AppError::MediaNotFound(item_id))?.0;
        if item_type != "book" {
            return Err(AppError::BadRequest(format!(
                "Reading lists only hold books, not '{}'", item_type
            )));
        }

        sqlx::query(
            "INSERT OR IGNORE INTO reading_list_items (reading_list_id, item_id, position)
             VALUES (?, ?, (SELECT COALESCE(MAX(position), -1) + 1 FROM reading_list_items WHERE reading_list_id = ?))"
        )
        .bind(list_id)
        .bind(item_id)
        .bind(list_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn remove_item(&self, list_id: i64, item_id: i64) -> Result<(), AppError> {
        sqlx::query("DELETE FROM reading_list_items WHERE reading_list_id = ? AND item_id = ?")
            .bind(list_id)
            .bind(item_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Rewrite the reading order. `item_ids` must be exactly the list's current
    /// members, in their new order.
    pub async fn reorder(&self, list_id: i64, item_ids: &[i64]) -> Result<(), AppError> {
        let mut current: Vec<i64> =
            sqlx::query_scalar("SELECT item_id FROM reading_list_items WHERE reading_list_id = ?")
                .bind(list_id)
                .fetch_all(&self.pool)
                .await?;
        let mut requested = item_ids.to_vec();
        current.sort_unstable();
        requested.sort_unstable();
        if current != requested {
            return Err(AppError::BadRequest(
                "Reorder must list every item in the reading list exactly once".to_string(),
            ));
        }

        let mut tx = self.pool.begin().await?;
        for (position, item_id) in item_ids.iter().enumerate() {
            sqlx::query("UPDATE reading_list_items SET position = ? WHERE reading_list_id = ? AND item_id = ?")
                .bind(position as i64)
                .bind(list_id)
                .bind(item_id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}

fn validate_name(name: &str) -> Result<&str, AppError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(AppError::BadRequest("Reading list name is required".to_string()));
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{seed_book, seed_library, seed_movie, seed_user, test_pool};

    /// Seed a book series and make `item_id` its chapter `chapter`.
    async fn into_series(pool: &SqlitePool, library_id: i64, series: &str, item_id: i64, chapter: f64) {
        sqlx::query("INSERT OR IGNORE INTO book_series (library_id, name) VALUES (?, ?)")
            .bind(library_id).bind(series).execute(pool).await.unwrap();
        sqlx::query(
            "UPDATE books SET chapter_number = ?,
                 book_series_id = (SELECT id FROM book_series WHERE library_id = ? AND name = ?)
             WHERE item_id = ?"
        )
        .bind(chapter).bind(library_id).bind(series).bind(item_id)
        .execute(pool).await.unwrap();
    }

    #[tokio::test]
    async fn holds_chapters_from_different_books_in_insertion_order() {
        let pool = test_pool().await;
        let user = seed_user(&pool, "a").await;
        let library = seed_library(&pool, "Books", "books").await;
        let a20 = seed_book(&pool, library, "/data/a/20.cbz", "Chapter 20").await;
        let b30 = seed_book(&pool, library, "/data/b/30.cbz", "Chapter 30").await;
        into_series(&pool, library, "Book One", a20, 20.0).await;
        into_series(&pool, library, "Book Two", b30, 30.0).await;

        let service = ReadingListsService::new(pool.clone());
        let list = service.create(user, "Tonight").await.unwrap();
        service.add_item(list.id, a20).await.unwrap();
        service.add_item(list.id, b30).await.unwrap();
        service.add_item(list.id, a20).await.unwrap(); // duplicate is ignored

        let detail = service.detail(list.id, user).await.unwrap();
        let ids: Vec<i64> = detail.items.iter().map(|e| e.item_id).collect();
        assert_eq!(ids, vec![a20, b30]);
        assert_eq!(detail.items[0].series_name.as_deref(), Some("Book One"));
        assert_eq!(detail.items[1].chapter_number, Some(30.0));
        assert!(!detail.items[0].completed);
        assert_eq!(service.list(user).await.unwrap()[0].item_count, 2);

        service.reorder(list.id, &[b30, a20]).await.unwrap();
        let ids: Vec<i64> = service.detail(list.id, user).await.unwrap()
            .items.iter().map(|e| e.item_id).collect();
        assert_eq!(ids, vec![b30, a20]);
        assert!(service.reorder(list.id, &[b30]).await.is_err());
    }

    #[tokio::test]
    async fn rejects_non_books_and_other_users() {
        let pool = test_pool().await;
        let alice = seed_user(&pool, "alice").await;
        let bob = seed_user(&pool, "bob").await;
        let library = seed_library(&pool, "Movies", "movies").await;
        let movie = seed_movie(&pool, library, "/data/heat.mkv", "Heat").await;

        let service = ReadingListsService::new(pool.clone());
        let list = service.create(alice, "Mine").await.unwrap();
        assert!(matches!(service.add_item(list.id, movie).await.unwrap_err(), AppError::BadRequest(_)));
        assert!(matches!(service.add_item(list.id, 9999).await.unwrap_err(), AppError::MediaNotFound(_)));
        assert!(matches!(service.assert_owner(list.id, bob).await.unwrap_err(), AppError::Forbidden(_)));
        assert!(service.create(alice, "   ").await.is_err());
    }

    #[tokio::test]
    async fn reports_the_callers_progress_per_item() {
        let pool = test_pool().await;
        let user = seed_user(&pool, "a").await;
        let library = seed_library(&pool, "Books", "books").await;
        let done = seed_book(&pool, library, "/data/1.cbz", "One").await;
        let started = seed_book(&pool, library, "/data/2.cbz", "Two").await;
        sqlx::query("INSERT INTO user_media_progress (user_id, item_id, position, total_duration) VALUES (?, ?, 19, 20), (?, ?, 3, 20)")
            .bind(user).bind(done).bind(user).bind(started)
            .execute(&pool).await.unwrap();

        let service = ReadingListsService::new(pool.clone());
        let list = service.create(user, "Progress").await.unwrap();
        service.add_item(list.id, done).await.unwrap();
        service.add_item(list.id, started).await.unwrap();

        let items = service.detail(list.id, user).await.unwrap().items;
        assert!(items[0].completed);
        assert!(!items[1].completed);
        assert_eq!(items[1].position, Some(3));
    }
}
