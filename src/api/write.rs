use axum::{
    Extension, Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, FromRequest, Multipart, Path, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
    routing::{delete, patch, post},
};
use keel_core::{AppState, AuthenticatedUser, FILE_SHARE_KEY_HEADER, ResourceBudgetRuntime};
use keel_mod_files::{FileRef, FilesProvider};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;

use super::{api_error, id_to_title, normalize_page_id, unavailable};
use crate::tags::canonicalize_user_tag;

#[cfg(test)]
mod image_reference_tests {
    use super::image_file_refs;
    use keel_mod_files::FileRef;

    #[test]
    fn extracts_unique_opaque_refs_from_image_urls_only() {
        let body = concat!(
            "![one](/wiki/image/0123456789abcdef0123456789abcdef?shareKey=old), ",
            "![duplicate](/wiki/image/0123456789abcdef0123456789abcdef), ",
            "![two](/wiki/image/ABCDEF0123456789ABCDEF0123456789), ",
            "![bad suffix](/wiki/image/1123456789abcdef0123456789abcdef.png), ",
            "![bad id](/wiki/image/2123456789abcdef0123456789abcdefx), ",
            "[not-an-image](/wiki/page/3123456789abcdef0123456789abcdef)"
        );

        let refs = image_file_refs(body).expect("valid references");

        assert_eq!(
            refs,
            vec![
                FileRef::parse("0123456789abcdef0123456789abcdef").unwrap(),
                FileRef::parse("abcdef0123456789abcdef0123456789").unwrap(),
            ]
        );
    }

    #[test]
    fn extracts_file_refs_from_legacy_inline_attachment_paths() {
        let file_ref = "0123456789abcdef0123456789abcdef";

        let refs = image_file_refs(&format!("![diagram](/img/{file_ref})"))
            .expect("valid legacy inline attachment reference");

        assert_eq!(refs, vec![FileRef::parse(file_ref).unwrap()]);
    }

    #[test]
    fn rejects_more_than_one_hundred_unique_image_refs() {
        let body = (0..=100)
            .map(|index| format!("![image](/wiki/image/{index:032x})"))
            .collect::<String>();

        assert!(image_file_refs(&body).is_err());
    }
}

#[cfg(test)]
mod tag_normalization_tests {
    use super::parse_tags;
    use serde_json::json;

    #[test]
    fn accepts_unicode_letters_and_normalizes_case_and_composition() {
        let value = json!(["Æble", "År", "ØL", "gra\u{30a}"]);

        let tags = parse_tags(Some(&value)).expect("Danish tags should be accepted");

        assert_eq!(
            tags,
            Some(vec![
                "user-gr\u{00e5}".into(),
                "user-\u{00e5}r".into(),
                "user-\u{00e6}ble".into(),
                "user-\u{00f8}l".into(),
            ])
        );
    }

    #[test]
    fn rejects_non_alphanumeric_punctuation_in_unicode_tags() {
        let value = json!(["fødsels-dag!"]);

        assert!(parse_tags(Some(&value)).is_err());
    }

    #[test]
    fn rejects_non_danish_unicode_letters() {
        let value = json!(["café"]);

        assert!(parse_tags(Some(&value)).is_err());
    }
}

const MAX_PAGE_BODY_BYTES: usize = 1_000_000;
const MAX_IMAGE_UPLOAD_BYTES: usize = 10 * 1024 * 1024;
pub(crate) const MAX_IMAGE_UPLOAD_BODY_BYTES: usize = MAX_IMAGE_UPLOAD_BYTES + 64 * 1024;
const MAX_PAGE_IMAGES: usize = 100;
const IMAGE_REFERENCE_LOCK_SQL: &str =
    "SELECT pg_advisory_xact_lock(hashtext('keel.wiki.image_references'))";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImageReferenceError {
    TooMany,
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/wiki/{id}", patch(save_page).delete(delete_page))
        .route("/wiki/{id}/", patch(save_page).delete(delete_page))
        .route("/wiki/{id}/tags/{tag}", post(add_tag).delete(remove_tag))
        .route("/wiki/{id}/tags/{tag}/", post(add_tag).delete(remove_tag))
        .route("/wiki/{id}/revisions", delete(clear_revisions))
        .route("/wiki/{id}/revisions/", delete(clear_revisions))
        .layer(DefaultBodyLimit::max(MAX_PAGE_BODY_BYTES + 16 * 1024))
}

pub(super) fn image_upload_routes() -> Router<AppState> {
    Router::new().route("/wiki/{id}/attach-image", post(attach_image))
}

fn wiki_multipart_error(error: axum::extract::multipart::MultipartError) -> Response {
    if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
        api_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Wiki image exceeds the upload limit",
        )
    } else {
        api_error(StatusCode::BAD_REQUEST, "Invalid Wiki image upload")
    }
}

#[derive(Deserialize)]
struct WritePageRequest {
    title: Option<String>,
    body: Option<String>,
    tags: Option<Value>,
    access: Option<String>,
    acl: Option<Value>,
}

async fn attach_image(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Extension(files): Extension<FilesProvider>,
    Extension(budgets): Extension<ResourceBudgetRuntime>,
    Path(path_id): Path<String>,
    headers: HeaderMap,
    request: Request,
) -> Result<Json<Value>, Response> {
    if user.id == "guest" {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "Sign in to attach Wiki images",
        ));
    }
    let id = normalize_page_id(&path_id);
    if id.is_empty() || id.len() > 255 {
        return Err(api_error(StatusCode::BAD_REQUEST, "Invalid Wiki page id"));
    }
    authorize_existing_page_write(&state, &user, &id, &headers).await?;
    let Some(_upload_permit) = budgets.try_acquire_upload() else {
        let mut response = api_error(StatusCode::SERVICE_UNAVAILABLE, "Upload capacity reached");
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
        return Err(response);
    };
    let (parts, body) = request.into_parts();
    let request = Request::from_parts(parts, budgets.limit_upload_body(body));
    let mut multipart = Multipart::from_request(request, &state)
        .await
        .map_err(|_| api_error(StatusCode::BAD_REQUEST, "Invalid Wiki image upload"))?;

    let mut uploaded = None;
    loop {
        let field = multipart.next_field().await.map_err(wiki_multipart_error)?;
        let Some(field) = field else { break };
        let Some(raw_name) = field.file_name().map(str::to_owned) else {
            continue;
        };
        let name = raw_name
            .rsplit(['/', '\\'])
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or("wiki-image")
            .to_owned();
        let mime_type = field
            .content_type()
            .unwrap_or_default()
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned();
        let content = field.bytes().await.map_err(wiki_multipart_error)?;
        if content.len() > MAX_IMAGE_UPLOAD_BYTES {
            return Err(api_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Wiki image exceeds the upload limit",
            ));
        }
        if !mime_type.to_ascii_lowercase().starts_with("image/") {
            return Err(api_error(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "Wiki attachments must be images",
            ));
        }
        uploaded = Some((name, mime_type, content));
        break;
    }
    let Some((name, mime_type, content)) = uploaded else {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "No Wiki image was uploaded",
        ));
    };

    ensure_writable_page(&state, &user, &id, &headers).await?;
    let file_ref = files
        .create_file_metadata(&user.id, &name, &mime_type)
        .await
        .map_err(file_upload_error)?;
    if let Err(error) = files.mark_file_internal(&file_ref).await {
        discard_unlinked_file(&files, &file_ref).await;
        return Err(file_upload_error(error));
    }
    if let Err(error) = files
        .replace_content(
            &file_ref,
            Body::from(content),
            MAX_IMAGE_UPLOAD_BYTES as u64,
        )
        .await
    {
        discard_unlinked_file(&files, &file_ref).await;
        return Err(file_upload_error(error));
    }

    if let Err(error) = link_image_to_page(&state, &user, &id, &headers, &file_ref).await {
        discard_unlinked_file(&files, &file_ref).await;
        return Err(error);
    }

    Ok(Json(json!({"hash": file_ref.as_str()})))
}

async fn link_image_to_page(
    state: &AppState,
    user: &AuthenticatedUser,
    id: &str,
    headers: &HeaderMap,
    file_ref: &FileRef,
) -> Result<(), Response> {
    let mut transaction = state.pool.begin().await.map_err(|_| unavailable())?;
    sqlx::query(IMAGE_REFERENCE_LOCK_SQL)
        .execute(&mut *transaction)
        .await
        .map_err(|_| unavailable())?;
    let page_exists = sqlx::query("SELECT id FROM wiki_pages WHERE id = $1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|_| unavailable())?
        .is_some();
    if !page_exists {
        return Err(api_error(StatusCode::NOT_FOUND, "Wiki page does not exist"));
    }
    let can_write = super::acl::can_access_page(
        &state.pool,
        id,
        user,
        "w",
        headers
            .get(FILE_SHARE_KEY_HEADER)
            .and_then(|value| value.to_str().ok()),
    )
    .await
    .map_err(|_| unavailable())?;
    if !can_write {
        return Err(api_error(StatusCode::FORBIDDEN, "Wiki page access denied"));
    }
    let active_file: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM files WHERE file_ref = $1 AND deleted_at IS NULL)",
    )
    .bind(file_ref.as_str())
    .fetch_one(&mut *transaction)
    .await
    .map_err(|_| unavailable())?;
    if !active_file {
        return Err(api_error(
            StatusCode::NOT_FOUND,
            "Wiki image does not exist",
        ));
    }
    sqlx::query(
        "INSERT INTO wiki_page_files (page_id, file_ref) VALUES ($1, $2) \
         ON CONFLICT (page_id, file_ref) DO NOTHING",
    )
    .bind(id)
    .bind(file_ref.as_str())
    .execute(&mut *transaction)
    .await
    .map_err(|_| unavailable())?;
    transaction.commit().await.map_err(|_| unavailable())?;
    Ok(())
}

async fn discard_unlinked_file(files: &FilesProvider, file_ref: &FileRef) {
    if files.delete_file(file_ref).await.is_ok() {
        let _ = files.purge_deleted_file(file_ref).await;
    }
}

async fn authorize_existing_page_write(
    state: &AppState,
    user: &AuthenticatedUser,
    id: &str,
    headers: &HeaderMap,
) -> Result<(), Response> {
    let existing: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM wiki_pages WHERE id = $1)")
            .bind(id)
            .fetch_one(&state.pool)
            .await
            .map_err(|_| unavailable())?;
    if !existing {
        return Ok(());
    }
    let can_write = super::acl::can_access_page(
        &state.pool,
        id,
        user,
        "w",
        headers
            .get(FILE_SHARE_KEY_HEADER)
            .and_then(|value| value.to_str().ok()),
    )
    .await
    .map_err(|_| unavailable())?;
    if !can_write {
        return Err(api_error(StatusCode::FORBIDDEN, "Wiki page access denied"));
    }
    Ok(())
}

async fn ensure_writable_page(
    state: &AppState,
    user: &AuthenticatedUser,
    id: &str,
    headers: &HeaderMap,
) -> Result<(), Response> {
    let existing: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM wiki_pages WHERE id = $1)")
            .bind(id)
            .fetch_one(&state.pool)
            .await
            .map_err(|_| unavailable())?;
    if !existing {
        let mut transaction = state.pool.begin().await.map_err(|_| unavailable())?;
        let inserted = sqlx::query(
            "INSERT INTO wiki_pages (id, owner_id, author_id, read_access, write_access) \
             VALUES ($1, $2, $2, 'shared', 'shared') ON CONFLICT (id) DO NOTHING",
        )
        .bind(id)
        .bind(&user.id)
        .execute(&mut *transaction)
        .await
        .map_err(|_| unavailable())?;
        if inserted.rows_affected() > 0 {
            super::acl::apply_user_default(&mut transaction, id, &user.id)
                .await
                .map_err(|_| unavailable())?;
        }
        transaction.commit().await.map_err(|_| unavailable())?;
    }
    let can_write = super::acl::can_access_page(
        &state.pool,
        id,
        user,
        "w",
        headers
            .get(FILE_SHARE_KEY_HEADER)
            .and_then(|value| value.to_str().ok()),
    )
    .await
    .map_err(|_| unavailable())?;
    if !can_write {
        return Err(api_error(StatusCode::FORBIDDEN, "Wiki page access denied"));
    }
    Ok(())
}

fn file_upload_error(error: keel_mod_files::FileContentError) -> Response {
    match error {
        keel_mod_files::FileContentError::TooLarge => api_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Wiki image exceeds the upload limit",
        ),
        keel_mod_files::FileContentError::QuotaExceeded => {
            api_error(StatusCode::PAYLOAD_TOO_LARGE, "Files quota exceeded")
        }
        keel_mod_files::FileContentError::InvalidName
        | keel_mod_files::FileContentError::InvalidMimeType => {
            api_error(StatusCode::BAD_REQUEST, "Invalid Wiki image metadata")
        }
        _ => unavailable(),
    }
}

async fn save_page(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Extension(files): Extension<FilesProvider>,
    Path(path_id): Path<String>,
    headers: HeaderMap,
    Json(request): Json<WritePageRequest>,
) -> Result<Json<Value>, Response> {
    let id = normalize_page_id(&path_id);
    if id.is_empty() || id.len() > 255 {
        return Err(api_error(StatusCode::BAD_REQUEST, "Invalid Wiki page id"));
    }
    let requested_acl = match request.acl.as_ref() {
        Some(Value::String(source)) if !source.is_empty() => Some(source.clone()),
        Some(Value::String(_)) | None => None,
        Some(_) => return Err(api_error(StatusCode::BAD_REQUEST, "Invalid Wiki ACL")),
    };
    if let Some(source) = requested_acl.as_deref() {
        super::acl::parse_acl(None, Some(source))?;
    }
    if request
        .body
        .as_ref()
        .is_some_and(|body| body.len() > MAX_PAGE_BODY_BYTES)
    {
        return Err(api_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Wiki page body is too large",
        ));
    }
    if request
        .title
        .as_ref()
        .is_some_and(|title| title.len() > 512)
    {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "Wiki page title is too long",
        ));
    }
    if request
        .access
        .as_deref()
        .is_some_and(|access| !matches!(access, "private" | "shared" | "public"))
    {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "Invalid Wiki access mode",
        ));
    }
    let submitted_tags = parse_tags(request.tags.as_ref())?;

    let mut transaction = state.pool.begin().await.map_err(|_| unavailable())?;
    sqlx::query(IMAGE_REFERENCE_LOCK_SQL)
        .execute(&mut *transaction)
        .await
        .map_err(|_| unavailable())?;
    let previous_image_refs: Vec<String> =
        sqlx::query_scalar("SELECT file_ref FROM wiki_page_files WHERE page_id = $1 FOR UPDATE")
            .bind(&id)
            .fetch_all(&mut *transaction)
            .await
            .map_err(|_| unavailable())?;
    let current = sqlx::query(
        "SELECT title, body, tags, owner_id, author_id, read_access, write_access \
         FROM wiki_pages WHERE id = $1 FOR UPDATE",
    )
    .bind(&id)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|_| unavailable())?;

    let requested_access = request.access.clone();
    let page_was_present = current.is_some();
    let (title, body, tags, read_access, write_access, owner_data) = if let Some(row) = current {
        let owner_id: Option<String> = row.try_get("owner_id").map_err(|_| unavailable())?;
        let write_access: String = row.try_get("write_access").map_err(|_| unavailable())?;
        let can_write = super::acl::can_access_page(
            &state.pool,
            &id,
            &user,
            "w",
            headers
                .get(FILE_SHARE_KEY_HEADER)
                .and_then(|value| value.to_str().ok()),
        )
        .await
        .map_err(|_| unavailable())?;
        if !can_write {
            return Err(api_error(StatusCode::FORBIDDEN, "Wiki page access denied"));
        }
        let old_body: String = row.try_get("body").map_err(|_| unavailable())?;
        if request
            .body
            .as_ref()
            .is_some_and(|new_body| new_body != &old_body)
        {
            let revision_id: i64 = sqlx::query_scalar(
                "INSERT INTO wiki_revisions \
                 (page_id, title, body, tags, read_access, write_access, author_id) \
                 SELECT id, title, body, tags, read_access, write_access, author_id \
                 FROM wiki_pages WHERE id = $1 RETURNING id",
            )
            .bind(&id)
            .fetch_one(&mut *transaction)
            .await
            .map_err(|_| unavailable())?;
            let old_image_refs = image_file_refs(&old_body).map_err(|_| {
                api_error(StatusCode::BAD_REQUEST, "Too many Wiki image references")
            })?;
            insert_revision_image_refs(&mut transaction, revision_id, &old_image_refs)
                .await
                .map_err(|_| unavailable())?;
            copy_page_acl_to_revision(&mut transaction, &id, revision_id)
                .await
                .map_err(|_| unavailable())?;
        }
        let old_title: String = row.try_get("title").map_err(|_| unavailable())?;
        let title = request.title.unwrap_or(old_title);
        let body = request.body.unwrap_or(old_body);
        let mut tags: Vec<String> = row.try_get("tags").map_err(|_| unavailable())?;
        if let Some(new_tags) = submitted_tags {
            tags.retain(|tag| !tag.starts_with("user-"));
            tags.extend(new_tags);
            tags.sort();
            tags.dedup();
        }
        let read_access: String = row.try_get("read_access").map_err(|_| unavailable())?;
        let (read_access, write_access) = request
            .access
            .map_or((read_access, write_access), |access| {
                (access, "private".to_owned())
            });
        let author_id = Some(user.id.clone());
        let owner_id = owner_id.or_else(|| Some(user.id.clone()));
        (
            title,
            body,
            tags,
            read_access,
            write_access,
            (owner_id, author_id),
        )
    } else {
        if user.id == "guest"
            || !user
                .permissions
                .iter()
                .any(|permission| permission == "wiki.create" || permission == "admin")
        {
            return Err(api_error(
                StatusCode::FORBIDDEN,
                "Only users with wiki.create permission can create pages",
            ));
        }
        let title = request.title.unwrap_or_default();
        let body = request.body.unwrap_or_default();
        let tags = submitted_tags.unwrap_or_default();
        let (read_access, write_access) = request.access.map_or_else(
            || ("shared".to_owned(), "shared".to_owned()),
            |access| (access, "private".to_owned()),
        );
        (
            title,
            body,
            tags,
            read_access,
            write_access,
            (Some(user.id.clone()), Some(user.id.clone())),
        )
    };

    let (owner_id, author_id) = owner_data;
    let acl_owner_id = owner_id.as_deref().unwrap_or(&user.id).to_owned();
    let image_refs = image_file_refs(&body)
        .map_err(|_| api_error(StatusCode::BAD_REQUEST, "Too many Wiki image references"))?;
    let image_ref_strings = image_refs
        .iter()
        .map(|file_ref| file_ref.as_str().to_owned())
        .collect::<Vec<_>>();
    let active_image_refs = sqlx::query_scalar::<_, String>(
        "SELECT file_ref FROM files WHERE file_ref = ANY($1) AND deleted_at IS NULL",
    )
    .bind(&image_ref_strings)
    .fetch_all(&mut *transaction)
    .await
    .map_err(|_| unavailable())?
    .into_iter()
    .collect::<std::collections::HashSet<_>>();
    let active_image_refs = image_refs
        .into_iter()
        .filter(|file_ref| active_image_refs.contains(file_ref.as_str()))
        .collect::<Vec<_>>();
    let result = sqlx::query(
        "INSERT INTO wiki_pages \
         (id, title, body, tags, owner_id, author_id, read_access, write_access, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now()) \
         ON CONFLICT (id) DO UPDATE SET title = EXCLUDED.title, body = EXCLUDED.body, \
         tags = EXCLUDED.tags, owner_id = EXCLUDED.owner_id, author_id = EXCLUDED.author_id, \
         read_access = EXCLUDED.read_access, write_access = EXCLUDED.write_access, updated_at = now() \
         WHERE wiki_pages.owner_id IS NOT DISTINCT FROM EXCLUDED.owner_id",
    )
    .bind(&id)
    .bind(&title)
    .bind(&body)
    .bind(&tags)
    .bind(owner_id)
    .bind(author_id)
    .bind(&read_access)
    .bind(&write_access)
    .execute(&mut *transaction)
    .await
    .map_err(|_| unavailable())?;
    if result.rows_affected() == 0 {
        return Err(api_error(StatusCode::CONFLICT, "Wiki page already exists"));
    }
    if let Some(source) = requested_acl.as_deref() {
        super::acl::apply_acl_string(&mut transaction, &id, &acl_owner_id, source)
            .await
            .map_err(|_| unavailable())?;
    } else if !page_was_present {
        if let Some(access) = requested_access.as_deref() {
            let acl_text = format!("r:{access};w:private");
            super::acl::apply_acl_string(&mut transaction, &id, &acl_owner_id, &acl_text)
                .await
                .map_err(|_| unavailable())?;
        } else {
            super::acl::apply_user_default(&mut transaction, &id, &user.id)
                .await
                .map_err(|_| unavailable())?;
        }
    } else if let Some(access) = requested_access.as_deref() {
        let acl_text = format!("r:{access};w:private");
        super::acl::apply_acl_string(&mut transaction, &id, &acl_owner_id, &acl_text)
            .await
            .map_err(|_| unavailable())?;
    }
    sqlx::query("DELETE FROM wiki_page_files WHERE page_id = $1")
        .bind(&id)
        .execute(&mut *transaction)
        .await
        .map_err(|_| unavailable())?;
    for file_ref in active_image_refs {
        sqlx::query(
            "INSERT INTO wiki_page_files (page_id, file_ref) VALUES ($1, $2) \
             ON CONFLICT (page_id, file_ref) DO NOTHING",
        )
        .bind(&id)
        .bind(file_ref.as_str())
        .execute(&mut *transaction)
        .await
        .map_err(|_| unavailable())?;
    }
    transaction.commit().await.map_err(|_| unavailable())?;
    purge_unreferenced_images(&state.pool, &files, &previous_image_refs).await?;

    let title = if title.is_empty() {
        id_to_title(&id)
    } else {
        title
    };
    let html = super::render_page_body(&state, &user, &body).await?;
    Ok(Json(json!({
        "id": id,
        "title": title,
        "body": body,
        "html": html
    })))
}

async fn insert_revision_image_refs(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    revision_id: i64,
    file_refs: &[FileRef],
) -> Result<(), sqlx::Error> {
    for file_ref in file_refs {
        sqlx::query(
            "INSERT INTO wiki_revision_files (revision_id, file_ref) \
             SELECT $1, file_ref FROM files WHERE file_ref = $2 AND deleted_at IS NULL \
             ON CONFLICT (revision_id, file_ref) DO NOTHING",
        )
        .bind(revision_id)
        .bind(file_ref.as_str())
        .execute(&mut **transaction)
        .await?;
    }
    Ok(())
}

async fn purge_unreferenced_images(
    pool: &sqlx::PgPool,
    files: &FilesProvider,
    candidate_refs: &[String],
) -> Result<(), Response> {
    if candidate_refs.is_empty() {
        return Ok(());
    }
    let mut transaction = pool.begin().await.map_err(|_| unavailable())?;
    sqlx::query(IMAGE_REFERENCE_LOCK_SQL)
        .execute(&mut *transaction)
        .await
        .map_err(|_| unavailable())?;
    let mut unreferenced = Vec::new();
    for file_ref in candidate_refs {
        let deleted_ref = sqlx::query_scalar::<_, String>(
            "UPDATE files SET deleted_at = COALESCE(deleted_at, now()), updated_at = now() \
             WHERE file_ref = $1 \
               AND NOT EXISTS (SELECT 1 FROM wiki_page_files WHERE file_ref = $1) \
               AND NOT EXISTS (SELECT 1 FROM wiki_revision_files WHERE file_ref = $1) \
             RETURNING file_ref",
        )
        .bind(file_ref)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|_| unavailable())?;
        if let Some(deleted_ref) = deleted_ref {
            unreferenced.push(deleted_ref);
        }
    }
    transaction.commit().await.map_err(|_| unavailable())?;
    for file_ref in unreferenced {
        let file_ref = FileRef::parse(&file_ref)
            .map_err(|_| api_error(StatusCode::SERVICE_UNAVAILABLE, "Wiki service unavailable"))?;
        match files.purge_deleted_file(&file_ref).await {
            Ok(()) | Err(keel_mod_files::FileContentError::FileNotFound) => {}
            Err(_) => return Err(unavailable()),
        }
    }
    Ok(())
}

async fn copy_page_acl_to_revision(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    page_id: &str,
    revision_id: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO wiki_revision_acl_rules \
         (revision_id, right_code, access_mode, role_id, permission_id) \
         SELECT $2, right_code, access_mode, role_id, permission_id \
         FROM wiki_page_acl_rules WHERE page_id = $1",
    )
    .bind(page_id)
    .bind(revision_id)
    .execute(&mut **transaction)
    .await?;
    sqlx::query(
        "INSERT INTO wiki_revision_acl_rule_users (rule_id, user_id) \
         SELECT revision_rules.id, page_targets.user_id \
         FROM wiki_page_acl_rules AS page_rules \
         JOIN wiki_page_acl_rule_users AS page_targets ON page_targets.rule_id = page_rules.id \
         JOIN wiki_revision_acl_rules AS revision_rules \
           ON revision_rules.revision_id = $2 AND revision_rules.right_code = page_rules.right_code \
         WHERE page_rules.page_id = $1",
    )
    .bind(page_id)
    .bind(revision_id)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

pub(crate) fn image_file_refs(body: &str) -> Result<Vec<FileRef>, ImageReferenceError> {
    let mut refs = Vec::new();
    for image_path_prefix in ["/wiki/image/", "/img/"] {
        let mut search_from = 0;
        while let Some(found) = body[search_from..].find(image_path_prefix) {
            let start = search_from + found + image_path_prefix.len();
            let Some(candidate) = body.get(start..start.saturating_add(32)) else {
                break;
            };
            let bytes = body.as_bytes();
            if bytes.get(start + 32).is_none_or(|next| {
                matches!(
                    *next,
                    b'?' | b'#'
                        | b')'
                        | b']'
                        | b'>'
                        | b' '
                        | b'\t'
                        | b'\n'
                        | b'\r'
                        | b'"'
                        | b'\''
                        | b','
                        | b';'
                )
            }) && let Ok(file_ref) = FileRef::parse(candidate)
                && !refs.contains(&file_ref)
            {
                refs.push(file_ref);
                if refs.len() > MAX_PAGE_IMAGES {
                    return Err(ImageReferenceError::TooMany);
                }
            }
            search_from = start + 32;
        }
    }
    Ok(refs)
}

fn parse_tags(value: Option<&Value>) -> Result<Option<Vec<String>>, Response> {
    let Some(value) = value else { return Ok(None) };
    let values = match value {
        Value::String(value) => value.split(',').map(str::to_owned).collect::<Vec<_>>(),
        Value::Array(values) => values
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| api_error(StatusCode::BAD_REQUEST, "Wiki tags must be strings"))
            })
            .collect::<Result<Vec<_>, _>>()?,
        _ => return Err(api_error(StatusCode::BAD_REQUEST, "Invalid Wiki tags")),
    };
    if values.len() > 100 {
        return Err(api_error(StatusCode::BAD_REQUEST, "Too many Wiki tags"));
    }
    let mut tags = Vec::new();
    for value in values {
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        let tag = canonicalize_user_tag(value)
            .ok_or_else(|| api_error(StatusCode::BAD_REQUEST, "Invalid Wiki tag"))?;
        let tag = if tag.starts_with("user-") {
            tag
        } else {
            format!("user-{tag}")
        };
        tags.push(tag);
    }
    tags.sort();
    tags.dedup();
    Ok(Some(tags))
}

async fn delete_page(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Extension(files): Extension<FilesProvider>,
    Path(path_id): Path<String>,
) -> Result<Json<bool>, Response> {
    if user.id == "guest" {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "Sign in to delete Wiki pages",
        ));
    }
    let id = normalize_page_id(&path_id);
    let mut transaction = state.pool.begin().await.map_err(|_| unavailable())?;
    sqlx::query(IMAGE_REFERENCE_LOCK_SQL)
        .execute(&mut *transaction)
        .await
        .map_err(|_| unavailable())?;
    let row = sqlx::query("SELECT 1 FROM wiki_pages WHERE id = $1 FOR UPDATE")
        .bind(&id)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|_| unavailable())?;
    let Some(_) = row else {
        transaction.rollback().await.map_err(|_| unavailable())?;
        return Ok(Json(true));
    };
    let can_write = super::acl::can_access_page(&state.pool, &id, &user, "w", None)
        .await
        .map_err(|_| unavailable())?;
    if !can_write {
        return Err(api_error(StatusCode::FORBIDDEN, "Wiki page access denied"));
    }
    let image_refs: Vec<String> = sqlx::query_scalar(
        "SELECT file_ref FROM wiki_page_files WHERE page_id = $1 \
         UNION SELECT image.file_ref FROM wiki_revision_files AS image \
         JOIN wiki_revisions AS revision ON revision.id = image.revision_id \
         WHERE revision.page_id = $1",
    )
    .bind(&id)
    .fetch_all(&mut *transaction)
    .await
    .map_err(|_| unavailable())?;
    sqlx::query("DELETE FROM wiki_pages WHERE id = $1")
        .bind(&id)
        .execute(&mut *transaction)
        .await
        .map_err(|_| unavailable())?;
    transaction.commit().await.map_err(|_| unavailable())?;
    purge_unreferenced_images(&state.pool, &files, &image_refs).await?;
    Ok(Json(true))
}

async fn add_tag(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Path((path_id, path_tag)): Path<(String, String)>,
) -> Result<Json<Value>, Response> {
    update_tag(state, user, path_id, path_tag, true).await
}

async fn remove_tag(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Path((path_id, path_tag)): Path<(String, String)>,
) -> Result<Json<Value>, Response> {
    update_tag(state, user, path_id, path_tag, false).await
}

async fn update_tag(
    state: AppState,
    user: AuthenticatedUser,
    path_id: String,
    path_tag: String,
    add: bool,
) -> Result<Json<Value>, Response> {
    let id = normalize_page_id(&path_id);
    let tag = canonicalize_user_tag(path_tag.trim())
        .ok_or_else(|| api_error(StatusCode::BAD_REQUEST, "Invalid Wiki tag"))?;
    let tag = if tag.starts_with("user-") {
        tag
    } else {
        format!("user-{tag}")
    };
    let row = sqlx::query("SELECT 1 FROM wiki_pages WHERE id = $1")
        .bind(&id)
        .fetch_optional(&state.pool)
        .await
        .map_err(|_| unavailable())?;
    let Some(_) = row else {
        return Err(api_error(StatusCode::NOT_FOUND, "Wiki page does not exist"));
    };
    let can_write = super::acl::can_access_page(&state.pool, &id, &user, "w", None)
        .await
        .map_err(|_| unavailable())?;
    if !can_write {
        return Err(api_error(StatusCode::FORBIDDEN, "Wiki page access denied"));
    }
    if add {
        sqlx::query(
            "UPDATE wiki_pages SET tags = CASE WHEN $2 = ANY(tags) THEN tags ELSE array_append(tags, $2) END, updated_at = now() WHERE id = $1",
        )
        .bind(id)
        .bind(tag)
        .execute(&state.pool)
        .await
        .map_err(|_| unavailable())?;
    } else {
        sqlx::query(
            "UPDATE wiki_pages SET tags = array_remove(tags, $2), updated_at = now() WHERE id = $1",
        )
        .bind(id)
        .bind(tag)
        .execute(&state.pool)
        .await
        .map_err(|_| unavailable())?;
    }
    Ok(Json(json!({"success": true})))
}

async fn clear_revisions(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Extension(files): Extension<FilesProvider>,
    Path(path_id): Path<String>,
) -> Result<Json<Value>, Response> {
    let id = normalize_page_id(&path_id);
    let mut transaction = state.pool.begin().await.map_err(|_| unavailable())?;
    sqlx::query(IMAGE_REFERENCE_LOCK_SQL)
        .execute(&mut *transaction)
        .await
        .map_err(|_| unavailable())?;
    let row = sqlx::query("SELECT owner_id, write_access FROM wiki_pages WHERE id = $1 FOR UPDATE")
        .bind(&id)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|_| unavailable())?;
    let Some(row) = row else {
        return Err(api_error(StatusCode::NOT_FOUND, "Page doesn't exist"));
    };
    let owner_id: Option<String> = row.try_get("owner_id").map_err(|_| unavailable())?;
    let can_write = super::acl::can_access_page(&state.pool, &id, &user, "w", None)
        .await
        .map_err(|_| unavailable())?;
    if !can_write {
        return Err(api_error(StatusCode::FORBIDDEN, "Wiki page access denied"));
    }
    let is_admin = user
        .permissions
        .iter()
        .any(|permission| permission == "admin");
    if owner_id.as_deref() != Some(user.id.as_str()) && !is_admin {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "Only the page owner can clear revisions",
        ));
    }
    let image_refs: Vec<String> = sqlx::query_scalar(
        "SELECT image.file_ref FROM wiki_revision_files AS image \
         JOIN wiki_revisions AS revision ON revision.id = image.revision_id \
         WHERE revision.page_id = $1",
    )
    .bind(&id)
    .fetch_all(&mut *transaction)
    .await
    .map_err(|_| unavailable())?;
    sqlx::query("DELETE FROM wiki_revisions WHERE page_id = $1")
        .bind(&id)
        .execute(&mut *transaction)
        .await
        .map_err(|_| unavailable())?;
    transaction.commit().await.map_err(|_| unavailable())?;
    purge_unreferenced_images(&state.pool, &files, &image_refs).await?;
    Ok(Json(json!({"success": true})))
}
