//! Per-user reading lists: ordered book items (chapters/volumes) that may span
//! several books, read in sequence in the reader.

use axum::{
    extract::{Path, State},
    http::StatusCode,
    Extension,
    Json,
};
use serde::Deserialize;
use sqlx::SqlitePool;
use crate::error::AppError;
use crate::api::middleware::AuthUser;
use crate::api::dtos::responses::{ReadingListDetail, ReadingListDto};
use crate::services::reading_lists_service::ReadingListsService;

#[derive(Deserialize)]
pub struct ReadingListNameRequest {
    pub name: String,
}

#[derive(Deserialize)]
pub struct AddItemRequest {
    pub item_id: i64,
}

#[derive(Deserialize)]
pub struct ReorderRequest {
    /// Every member's item id, in the new reading order.
    pub item_ids: Vec<i64>,
}

pub async fn list_reading_lists(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<AuthUser>,
) -> Result<Json<Vec<ReadingListDto>>, AppError> {
    Ok(Json(ReadingListsService::new(pool).list(user.id).await?))
}

pub async fn create_reading_list(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<AuthUser>,
    Json(payload): Json<ReadingListNameRequest>,
) -> Result<Json<ReadingListDto>, AppError> {
    Ok(Json(ReadingListsService::new(pool).create(user.id, &payload.name).await?))
}

pub async fn get_reading_list(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<i64>,
) -> Result<Json<ReadingListDetail>, AppError> {
    let service = ReadingListsService::new(pool);
    service.assert_owner(id, user.id).await?;
    Ok(Json(service.detail(id, user.id).await?))
}

pub async fn rename_reading_list(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<i64>,
    Json(payload): Json<ReadingListNameRequest>,
) -> Result<StatusCode, AppError> {
    let service = ReadingListsService::new(pool);
    service.assert_owner(id, user.id).await?;
    service.rename(id, &payload.name).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete_reading_list(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<i64>,
) -> Result<StatusCode, AppError> {
    let service = ReadingListsService::new(pool);
    service.assert_owner(id, user.id).await?;
    service.delete(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn add_item(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<i64>,
    Json(payload): Json<AddItemRequest>,
) -> Result<StatusCode, AppError> {
    let service = ReadingListsService::new(pool);
    service.assert_owner(id, user.id).await?;
    service.add_item(id, payload.item_id).await?;
    Ok(StatusCode::OK)
}

pub async fn reorder_items(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<i64>,
    Json(payload): Json<ReorderRequest>,
) -> Result<StatusCode, AppError> {
    let service = ReadingListsService::new(pool);
    service.assert_owner(id, user.id).await?;
    service.reorder(id, &payload.item_ids).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn remove_item(
    State(pool): State<SqlitePool>,
    Extension(user): Extension<AuthUser>,
    Path((id, item_id)): Path<(i64, i64)>,
) -> Result<StatusCode, AppError> {
    let service = ReadingListsService::new(pool);
    service.assert_owner(id, user.id).await?;
    service.remove_item(id, item_id).await?;
    Ok(StatusCode::NO_CONTENT)
}
