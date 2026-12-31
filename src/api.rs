use std::collections::{HashMap, HashSet};

use crate::tags::normalize_search_text;
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{
        HeaderMap, HeaderValue, StatusCode,
        header::{
            CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_SECURITY_POLICY, CONTENT_TYPE,
            X_CONTENT_TYPE_OPTIONS,
        },
    },
    response::{IntoResponse, Response},
    routing::{get, post},
};
use keel_core::{AppState, AuthenticatedUser, FILE_SHARE_KEY_HEADER};
use keel_mod_files::{FileRef, FilesProvider};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;

mod acl;
mod markdown;
mod setup;
mod write;
pub(crate) use write::image_file_refs;

const MAX_SEARCH_CANDIDATES: i64 = 5_000;
const MAX_TITLE_LOOKUP_QUERY_BYTES: usize = 8_192;
const MAX_TITLE_LOOKUPS: usize = 100;
type PageRevisionValues = (
    String,
    String,
    Vec<String>,
    Option<String>,
    Option<String>,
    String,
    Option<i64>,
    Vec<Value>,
);

pub(crate) fn open_routes() -> Router<AppState> {
    Router::new()
        .route("/wiki/generate-id", post(generate_id))
        .route("/wiki/generate-id/", post(generate_id))
        .layer(DefaultBodyLimit::max(16 * 1024))
}

/// Routes that need an authenticated profile for domain ACL checks, but are
/// intentionally not gated by the global `wiki.read` permission.
pub(crate) fn authenticated_routes(files: FilesProvider) -> Router<AppState> {
    Router::new()
        .route("/wiki/image/{id}", get(get_image))
        .route("/wiki/image/{id}/", get(get_image))
        .merge(acl::routes())
        .layer(Extension(files))
}

pub(crate) fn write_routes(files: FilesProvider) -> Router<AppState> {
    write::routes()
        .merge(setup::my_routes())
        .layer(Extension(files))
}

pub(crate) fn setup_routes() -> Router<AppState> {
    setup::admin_routes()
}

pub(crate) fn read_routes() -> Router<AppState> {
    Router::new()
        .route("/wiki", get(list_pages))
        .route("/wiki/", get(list_pages))
        .route("/wiki/exists", get(page_exists))
        .route("/wiki/exists/", get(page_exists))
        .route("/wiki/titles", get(page_titles))
        .route("/wiki/titles/", get(page_titles))
        .route("/wiki/search", get(search_pages))
        .route("/wiki/search/", get(search_pages))
        .route("/wiki/{id}", get(get_page))
        .route("/wiki/{id}/", get(get_page))
}

async fn get_image(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Extension(files): Extension<FilesProvider>,
    Path(path_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let file_ref = FileRef::parse(&path_id).map_err(|_| StatusCode::NOT_FOUND.into_response())?;
    let metadata = files
        .get_file_metadata(&file_ref)
        .await
        .map_err(|_| unavailable())?
        .ok_or_else(|| StatusCode::NOT_FOUND.into_response())?;
    if !metadata
        .mime_type
        .to_ascii_lowercase()
        .starts_with("image/")
    {
        return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response());
    }
    let content_type = HeaderValue::from_str(&metadata.mime_type)
        .map_err(|_| StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response())?;

    let page_rows = sqlx::query(
        "SELECT page.id, page.owner_id, page.read_access \
         FROM wiki_pages AS page \
         WHERE EXISTS ( \
             SELECT 1 FROM wiki_page_files AS image \
             WHERE image.page_id = page.id AND image.file_ref = $1 \
         ) OR EXISTS ( \
             SELECT 1 FROM wiki_revision_files AS image \
             JOIN wiki_revisions AS revision ON revision.id = image.revision_id \
             WHERE revision.page_id = page.id AND image.file_ref = $1 \
         )",
    )
    .bind(file_ref.as_str())
    .fetch_all(&state.pool)
    .await
    .map_err(|_| unavailable())?;
    if page_rows.is_empty() {
        return Err(StatusCode::NOT_FOUND.into_response());
    }
    let mut has_accessible_page = false;
    for row in page_rows {
        let page_id: String = row.try_get("id").map_err(|_| unavailable())?;
        let has_access =
            acl::can_access_page(&state.pool, &page_id, &user, "r", share_key(&headers))
                .await
                .map_err(|_| unavailable())?;
        if has_access {
            has_accessible_page = true;
            break;
        }
    }
    if !has_accessible_page {
        return Err(api_error(StatusCode::FORBIDDEN, "Wiki image access denied"));
    }

    let body = files
        .open_content(&file_ref)
        .await
        .map_err(|error| match error {
            keel_mod_files::FileContentError::FileNotFound => StatusCode::NOT_FOUND.into_response(),
            _ => unavailable(),
        })?;
    let mut response = body.into_response();
    response.headers_mut().insert(CONTENT_TYPE, content_type);
    response
        .headers_mut()
        .insert(CONTENT_DISPOSITION, HeaderValue::from_static("inline"));
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    response
        .headers_mut()
        .insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    response.headers_mut().insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox; default-src 'none'; script-src 'none'"),
    );
    Ok(response)
}

#[derive(Deserialize)]
struct GenerateIdRequest {
    id: String,
    #[serde(rename = "ensureNew")]
    ensure_new: Option<bool>,
}

async fn generate_id(
    State(state): State<AppState>,
    Json(request): Json<GenerateIdRequest>,
) -> Response {
    let original = normalize_page_id(&request.id);
    if original.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "Id not provided");
    }
    let mut id = original.clone();
    if request.ensure_new == Some(true) {
        let mut suffix = 1u64;
        loop {
            match sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM wiki_pages WHERE id = $1)",
            )
            .bind(&id)
            .fetch_one(&state.pool)
            .await
            {
                Ok(false) => break,
                Ok(true) => {
                    id = format!("{original}-{suffix}");
                    suffix = suffix.saturating_add(1);
                    if suffix == u64::MAX {
                        return api_error(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "Wiki service unavailable",
                        );
                    }
                }
                Err(_) => {
                    return api_error(StatusCode::SERVICE_UNAVAILABLE, "Wiki service unavailable");
                }
            }
        }
    }
    Json(id).into_response()
}

async fn list_pages(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
) -> Result<Json<Vec<Value>>, Response> {
    let rows = sqlx::query(
        "SELECT id, title, owner_id, read_access FROM wiki_pages \
         ORDER BY lower(title), id LIMIT $1",
    )
    .bind(MAX_SEARCH_CANDIDATES.saturating_add(1))
    .fetch_all(&state.pool)
    .await
    .map_err(|_| unavailable())?;
    if rows.len() as i64 > MAX_SEARCH_CANDIDATES {
        return Err(api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Wiki result limit exceeded",
        ));
    }
    let mut pages = Vec::new();
    for row in rows {
        let id: String = row.try_get("id").map_err(|_| unavailable())?;
        let title: String = row.try_get("title").map_err(|_| unavailable())?;
        let can_read = acl::can_access_page(&state.pool, &id, &user, "r", None)
            .await
            .map_err(|_| unavailable())?;
        let owner_id: Option<String> = row.try_get("owner_id").map_err(|_| unavailable())?;
        let read_access: String = row.try_get("read_access").map_err(|_| unavailable())?;
        if !can_read {
            continue;
        }
        pages.push(json!({
            "id": id,
            "title": effective_title(&id, &title),
            "private": read_access == "private",
            "mine": owner_id.as_deref() == Some(user.id.as_str())
        }));
    }
    Ok(Json(pages))
}

#[derive(Deserialize)]
struct ExistsQuery {
    id: String,
}

async fn page_exists(
    State(state): State<AppState>,
    Query(query): Query<ExistsQuery>,
) -> Result<Json<bool>, Response> {
    let id = normalize_page_id(&query.id);
    let exists = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM wiki_pages WHERE id = $1)")
        .bind(id)
        .fetch_one(&state.pool)
        .await
        .map_err(|_| unavailable())?;
    Ok(Json(exists))
}

#[derive(Deserialize)]
struct TitlesQuery {
    ids: String,
}

async fn page_titles(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Query(query): Query<TitlesQuery>,
) -> Result<Response, Response> {
    if query.ids.len() > MAX_TITLE_LOOKUP_QUERY_BYTES {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "Wiki title lookup request is too large",
        ));
    }
    let mut ids = Vec::new();
    for id in query.ids.split(',') {
        if id.is_empty()
            || id.len() > 255
            || !id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return Err(api_error(
                StatusCode::BAD_REQUEST,
                "Wiki title lookup contains an invalid page id",
            ));
        }
        if !ids.iter().any(|existing| existing == id) {
            ids.push(id.to_owned());
            if ids.len() > MAX_TITLE_LOOKUPS {
                return Err(api_error(
                    StatusCode::BAD_REQUEST,
                    "Too many Wiki title lookups",
                ));
            }
        }
    }

    let rows =
        sqlx::query("SELECT id, title, owner_id, read_access FROM wiki_pages WHERE id = ANY($1)")
            .bind(&ids)
            .fetch_all(&state.pool)
            .await
            .map_err(|_| unavailable())?;
    let mut titles = Vec::with_capacity(rows.len());
    for row in rows {
        let id: String = row.try_get("id").map_err(|_| unavailable())?;
        let title: String = row.try_get("title").map_err(|_| unavailable())?;
        let can_read = acl::can_access_page(&state.pool, &id, &user, "r", None)
            .await
            .map_err(|_| unavailable())?;
        if can_read {
            titles.push(json!({"id": id, "title": effective_title(&id, &title)}));
        }
    }
    let mut response = Json(titles).into_response();
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    Ok(response)
}

#[derive(Deserialize)]
struct SearchQuery {
    filter: Option<String>,
}

#[derive(Deserialize)]
struct PageQuery {
    #[serde(default, deserialize_with = "deserialize_revision")]
    revision: Option<i64>,
}

fn deserialize_revision<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer)?
        .filter(|value| !value.is_empty())
        .map(|value| value.parse::<i64>().map_err(serde::de::Error::custom))
        .transpose()
}

async fn search_pages(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Query(query): Query<SearchQuery>,
) -> Result<Json<Vec<Value>>, Response> {
    let filter = query.filter.unwrap_or_default().trim().to_lowercase();
    if filter.is_empty() {
        return Ok(Json(Vec::new()));
    }
    if filter.len() > 256 {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "Wiki search filter is too long",
        ));
    }
    let author_filter = search_author_filter(&state, &filter).await?;
    let rows = sqlx::query(
        "SELECT page.id, page.title, page.body, page.tags, page.owner_id, page.author_id, \
                page.read_access, page.updated_at::text AS modified, \
                owner.name AS owner_name, author.name AS author_name \
         FROM wiki_pages AS page \
         LEFT JOIN users AS owner ON owner.id = page.owner_id \
         LEFT JOIN users AS author ON author.id = page.author_id \
         ORDER BY lower(page.title), page.id LIMIT $1",
    )
    .bind(MAX_SEARCH_CANDIDATES.saturating_add(1))
    .fetch_all(&state.pool)
    .await
    .map_err(|_| unavailable())?;
    if rows.len() as i64 > MAX_SEARCH_CANDIDATES {
        return Err(api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Wiki search limit exceeded",
        ));
    }
    let mut results = Vec::new();
    for row in rows {
        let id: String = row.try_get("id").map_err(|_| unavailable())?;
        let title: String = row.try_get("title").map_err(|_| unavailable())?;
        let body: String = row.try_get("body").map_err(|_| unavailable())?;
        let tags: Vec<String> = row.try_get("tags").map_err(|_| unavailable())?;
        let owner_id: Option<String> = row.try_get("owner_id").map_err(|_| unavailable())?;
        let owner_name: Option<String> = row.try_get("owner_name").map_err(|_| unavailable())?;
        let read_access: String = row.try_get("read_access").map_err(|_| unavailable())?;
        let author_id: Option<String> = row.try_get("author_id").map_err(|_| unavailable())?;
        let author_name: Option<String> = row.try_get("author_name").map_err(|_| unavailable())?;
        let can_read = acl::can_access_page(&state.pool, &id, &user, "r", None)
            .await
            .map_err(|_| unavailable())?;
        let modified: String = row.try_get("modified").map_err(|_| unavailable())?;
        if !can_read
            || author_filter.as_ref().is_some_and(|ids| {
                author_id
                    .as_deref()
                    .is_none_or(|author| !ids.contains(author))
            })
            || !matches_search_filter(&filter, &effective_title(&id, &title), &body, &tags)
        {
            continue;
        }
        let user_tags = tags
            .iter()
            .filter_map(|tag| tag.strip_prefix("user-"))
            .collect::<Vec<_>>();
        results.push(json!({
            "id": id,
            "title": effective_title(&id, &title),
            "private": read_access == "private",
            "tags": user_tags,
            "mine": owner_id.as_deref() == Some(user.id.as_str()),
            "modified": modified,
            "owner": owner_id.map(|id| json!({"id": id, "name": owner_name})),
            "author": author_id.map(|id| json!({"id": id, "name": author_name}))
        }));
    }
    Ok(Json(results))
}

async fn get_page(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(path_id): Path<String>,
    headers: HeaderMap,
    Query(query): Query<PageQuery>,
) -> Result<Json<Value>, Response> {
    let id = normalize_page_id(&path_id);
    if id.is_empty() {
        return Err(StatusCode::NOT_FOUND.into_response());
    }
    let mut row = sqlx::query(
        "SELECT page.id, page.title, page.body, page.tags, page.owner_id, page.author_id, \
                page.read_access, page.write_access, page.updated_at::text AS modified, \
                author.name AS author_name \
         FROM wiki_pages AS page \
         LEFT JOIN users AS author ON author.id = page.author_id \
         WHERE page.id = $1",
    )
    .bind(&id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|_| unavailable())?;
    if row.is_none() && ensure_private_index_page(&state, &user, &id).await? {
        row = sqlx::query(
            "SELECT page.id, page.title, page.body, page.tags, page.owner_id, page.author_id, \
                    page.read_access, page.write_access, page.updated_at::text AS modified, \
                    author.name AS author_name \
             FROM wiki_pages AS page \
             LEFT JOIN users AS author ON author.id = page.author_id \
             WHERE page.id = $1",
        )
        .bind(&id)
        .fetch_optional(&state.pool)
        .await
        .map_err(|_| unavailable())?;
    }
    let Some(row) = row else {
        return Ok(Json(null_page(&id)));
    };
    let can_read = acl::can_access_page(&state.pool, &id, &user, "r", share_key(&headers))
        .await
        .map_err(|_| unavailable())?;
    if !can_read {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({"error": "Wiki page access denied"})),
        )
            .into_response());
    }
    let can_write = acl::can_access_page(&state.pool, &id, &user, "w", share_key(&headers))
        .await
        .map_err(|_| unavailable())?;
    let rights = format!(
        "{}{}",
        if can_read { "r" } else { "" },
        if can_write { "w" } else { "" }
    );
    let active_title: String = row.try_get("title").map_err(|_| unavailable())?;
    let active_body: String = row.try_get("body").map_err(|_| unavailable())?;
    let active_tags: Vec<String> = row.try_get("tags").map_err(|_| unavailable())?;
    let active_author_id: Option<String> = row.try_get("author_id").map_err(|_| unavailable())?;
    let active_author_name: Option<String> =
        row.try_get("author_name").map_err(|_| unavailable())?;
    let active_modified: String = row.try_get("modified").map_err(|_| unavailable())?;

    let (title, body, tags, author_id, author_name, modified, revision_id, revisions):
        PageRevisionValues =
        if let Some(revision_id) = query.revision
    {
        let revision = sqlx::query(
            "SELECT revision.title, revision.body, revision.tags, revision.author_id, \
                        revision.created_at::text AS modified, author.name AS author_name \
                 FROM wiki_revisions AS revision \
                 LEFT JOIN users AS author ON author.id = revision.author_id \
                 WHERE revision.id = $1 AND revision.page_id = $2",
        )
        .bind(revision_id)
        .bind(&id)
        .fetch_optional(&state.pool)
        .await
        .map_err(|_| unavailable())?;
        let Some(revision) = revision else {
            return Ok(Json(null_page(&id)));
        };
        (
            revision.try_get("title").map_err(|_| unavailable())?,
            revision.try_get("body").map_err(|_| unavailable())?,
            revision.try_get("tags").map_err(|_| unavailable())?,
            revision.try_get("author_id").map_err(|_| unavailable())?,
            revision.try_get("author_name").map_err(|_| unavailable())?,
            revision.try_get("modified").map_err(|_| unavailable())?,
            Some(revision_id),
            Vec::new(),
        )
    } else {
        let revision_rows = sqlx::query(
            "SELECT revision.id, revision.created_at::text AS modified, \
                        revision.author_id, author.name AS author_name \
                 FROM wiki_revisions AS revision \
                 LEFT JOIN users AS author ON author.id = revision.author_id \
                 WHERE revision.page_id = $1 \
                 ORDER BY revision.created_at, revision.id",
        )
        .bind(&id)
        .fetch_all(&state.pool)
        .await
        .map_err(|_| unavailable())?;
        let mut revisions = Vec::with_capacity(revision_rows.len());
        for revision in revision_rows {
            let revision_id: i64 = revision.try_get("id").map_err(|_| unavailable())?;
            let modified: String = revision.try_get("modified").map_err(|_| unavailable())?;
            let author_id: Option<String> =
                revision.try_get("author_id").map_err(|_| unavailable())?;
            let author_name: Option<String> =
                revision.try_get("author_name").map_err(|_| unavailable())?;
            revisions.push(json!({
                "id": revision_id,
                "modified": modified,
                "author": author_id.map(|id| json!({
                    "id": id,
                    "name": author_name.unwrap_or_default()
                }))
            }));
        }
        (
            active_title,
            active_body,
            active_tags,
            active_author_id,
            active_author_name,
            active_modified,
            None,
            revisions,
        )
    };
    let tags = tags
        .into_iter()
        .filter_map(|tag| tag.strip_prefix("user-").map(str::to_owned))
        .collect::<Vec<_>>();
    Ok(Json(json!({
        "id": id,
        "revisionId": revision_id,
        "title": effective_title(&id, &title),
        "body": body,
        "html": render_page_body(&state, &user, &body).await?,
        "exists": true,
        "tags": tags,
        "rights": rights,
        "modified": modified,
        "revisions": revisions,
        "author": author_id.map(|id| json!({"id": id, "name": author_name.unwrap_or_default()}))
    })))
}

fn share_key(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(FILE_SHARE_KEY_HEADER)
        .and_then(|value| value.to_str().ok())
}

fn null_page(id: &str) -> Value {
    json!({
        "id": id,
        "revisionId": null,
        "title": id_to_title(id),
        "body": "",
        "html": "",
        "exists": false,
        "tags": [],
        "rights": "rw",
        "modified": null,
        "revisions": [],
        "author": null
    })
}

async fn ensure_private_index_page(
    state: &AppState,
    user: &AuthenticatedUser,
    id: &str,
) -> Result<bool, Response> {
    if user.id == "guest" || id != format!("index-private-{}", user.id) {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO wiki_pages \
         (id, title, body, owner_id, author_id, read_access, write_access) \
         SELECT $1, users.name || ' - Private wiki', \
                'Hi ' || users.name || ',' || E'\\n\\nWelcome to your private wiki page!', \
                users.id, users.id, 'private', 'private' \
         FROM users WHERE users.id = $2 AND users.active \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(id)
    .bind(&user.id)
    .execute(&state.pool)
    .await
    .map_err(|_| unavailable())?;
    Ok(true)
}

pub(crate) fn normalize_page_id(value: &str) -> String {
    let trimmed = value.trim();
    let lower = trimmed.to_lowercase();
    let replaced = lower.replace('/', "-");
    let filtered = replaced
        .chars()
        .filter(|character| character.is_ascii_alphanumeric() || matches!(character, ' ' | '-'))
        .collect::<String>();
    let mut result = String::new();
    let mut dash = false;
    for character in filtered.chars() {
        if character.is_whitespace() || character == '-' {
            if !dash {
                result.push('-');
                dash = true;
            }
        } else {
            result.push(character);
            dash = false;
        }
    }
    result.trim_matches('-').chars().take(255).collect()
}

fn effective_title(id: &str, title: &str) -> String {
    if title.is_empty() {
        id_to_title(id)
    } else {
        title.to_owned()
    }
}

fn id_to_title(id: &str) -> String {
    if id == "index" {
        return "Wiki Index".to_owned();
    }
    let mut characters = id.chars();
    characters
        .next()
        .map(|first| {
            first.to_uppercase().collect::<String>() + &characters.as_str().replace('-', " ")
        })
        .unwrap_or_default()
}

async fn search_author_filter(
    state: &AppState,
    filter: &str,
) -> Result<Option<HashSet<String>>, Response> {
    let mut matched_authors: Option<HashSet<String>> = None;
    for term in filter.split_whitespace() {
        let authors = if let Some(role) = term.strip_prefix("role:") {
            sqlx::query_scalar::<_, String>("SELECT id FROM users WHERE active AND roles ? $1")
                .bind(role)
                .fetch_all(&state.pool)
                .await
                .map_err(|_| unavailable())?
        } else if let Some(permission) = term.strip_prefix("permission:") {
            sqlx::query_scalar::<_, String>(
                "SELECT DISTINCT users.id FROM users \
                 CROSS JOIN LATERAL jsonb_array_elements_text(users.roles) AS user_role(role_id) \
                 JOIN role_permissions ON role_permissions.role_id = user_role.role_id \
                 WHERE users.active AND role_permissions.permission_id = $1",
            )
            .bind(permission)
            .fetch_all(&state.pool)
            .await
            .map_err(|_| unavailable())?
        } else {
            continue;
        };
        let authors = authors.into_iter().collect::<HashSet<_>>();
        if let Some(matched) = &mut matched_authors {
            matched.retain(|author| authors.contains(author));
        } else {
            matched_authors = Some(authors);
        }
    }
    Ok(matched_authors)
}

fn matches_search_filter(filter: &str, title: &str, body: &str, tags: &[String]) -> bool {
    let terms = filter.split_whitespace().collect::<Vec<_>>();
    !terms.is_empty()
        && terms.into_iter().all(|term| {
            let term = normalize_search_text(term);
            if term == "*" {
                return true;
            }
            if let Some(tag) = term.strip_prefix("tag:") {
                return !tag.is_empty()
                    && tags.iter().any(|candidate| {
                        normalize_search_text(candidate) == format!("user-{tag}")
                    });
            }
            if term.starts_with("permission:") || term.starts_with("role:") {
                return true;
            }
            title.to_lowercase().contains(&term)
                || body.to_lowercase().contains(&term)
                || tags.iter().any(|tag| {
                    let tag = normalize_search_text(tag);
                    tag == format!("user-{term}") || tag.contains(&term)
                })
        })
}

pub(super) async fn render_page_body(
    state: &AppState,
    user: &AuthenticatedUser,
    body: &str,
) -> Result<String, Response> {
    let page_ids = markdown::wiki_page_link_ids(body);
    let mut titles = HashMap::new();
    if !page_ids.is_empty() {
        let rows = sqlx::query("SELECT id, title FROM wiki_pages WHERE id = ANY($1)")
            .bind(&page_ids)
            .fetch_all(&state.pool)
            .await
            .map_err(|_| unavailable())?;
        for row in rows {
            let id: String = row.try_get("id").map_err(|_| unavailable())?;
            let title: String = row.try_get("title").map_err(|_| unavailable())?;
            if acl::can_access_page(&state.pool, &id, user, "r", None)
                .await
                .map_err(|_| unavailable())?
            {
                titles.insert(id.clone(), effective_title(&id, &title));
            }
        }
    }
    Ok(markdown::render_body(
        body,
        &titles,
        &state.public_urls.api_url,
    ))
}

fn api_error(status: StatusCode, error: &'static str) -> Response {
    (status, Json(json!({"success": false, "error": error}))).into_response()
}

fn unavailable() -> Response {
    api_error(StatusCode::SERVICE_UNAVAILABLE, "Wiki service unavailable")
}

#[cfg(test)]
mod markdown_rendering_tests {
    use std::collections::HashMap;

    use super::markdown::render_body;

    const TEST_API_BASE: &str = "http://localhost:18080/api";

    fn render(body: &str) -> String {
        render_body(body, &HashMap::new(), TEST_API_BASE)
    }

    #[test]
    fn renders_markdown_headings_and_inline_emphasis() {
        let html = render("## Hej\n\n**bold** and *italic*");

        assert!(html.contains("<h2>Hej</h2>"));
        assert!(html.contains("<strong>bold</strong>"));
        assert!(html.contains("<em>italic</em>"));
    }

    #[test]
    fn escapes_raw_html_while_rendering_markdown() {
        let html = render("## Safe\n\n<script>alert(1)</script>");

        assert!(html.contains("<h2>Safe</h2>"));
        assert!(!html.contains("<script>"));
        assert!(html.contains("&lt;script&gt;"));
    }

    #[test]
    fn renders_markdown_tables() {
        let html = render("| A | B |\n| --- | --- |\n| 1 | 2 |");

        assert!(html.contains("<table>"));
        assert!(html.contains("<th>A</th>"));
        assert!(html.contains("<td>1</td>"));
    }

    #[test]
    fn preserves_legacy_line_breaks_and_wiki_links() {
        let html = render("First line\nSecond line\n\n[[my-page]] and [[/user/ahk]]");

        assert!(html.contains("First line<br />\nSecond line"));
        assert!(html.contains("href=\"/wiki/my-page\">My page</a>"));
        assert!(html.contains("href=\"/user/ahk\">ahk</a>"));
    }

    #[test]
    fn rewrites_image_paths_to_absolute_api_urls() {
        let file_ref = "0123456789abcdef0123456789abcdef";
        for destination in [
            format!("/img/{file_ref}?shareKey=legacy"),
            format!("/wiki/image/{file_ref}"),
            format!("/api/wiki/image/{file_ref}"),
        ] {
            let html = render(&format!("![diagram]({destination})"));

            assert!(
                html.contains(&format!("src=\"{TEST_API_BASE}/wiki/image/{file_ref}\"")),
                "{html}"
            );
        }
    }

    #[test]
    fn prevents_unsafe_markdown_link_schemes() {
        let html = render("[run](javascript:alert(1))");

        assert!(!html.contains("javascript:"));
        assert!(html.contains("href=\"#\">run</a>"));
    }

    #[test]
    fn uses_actual_title_for_existing_wiki_pages() {
        let titles =
            HashMap::from([("project-overview".to_owned(), "Project Overview".to_owned())]);
        let html = render_body("[[project-overview]]", &titles, TEST_API_BASE);

        assert!(html.contains("href=\"/wiki/project-overview\">Project Overview</a>"));
    }

    #[test]
    fn automatically_links_bare_urls_but_not_code() {
        let html = render("Visit www.example.com and https://example.org\n`www.hidden.com`");

        assert!(html.contains("href=\"http://www.example.com\">www.example.com</a>"));
        assert!(html.contains("href=\"https://example.org\">https://example.org</a>"));
        assert!(!html.contains("href=\"www.hidden.com\""));
    }

    #[test]
    fn automatically_links_plain_email_addresses() {
        let html = render("Contact alice@example.com today");

        assert!(
            html.contains("href=\"mailto:alice@example.com\">alice@example.com</a>"),
            "{html}"
        );
    }

    #[test]
    fn does_not_autolink_unsupported_url_schemes() {
        let html = render("ftp://example.org dict://example.org");

        assert!(!html.contains("<a "));
        assert!(html.contains("ftp://example.org"));
        assert!(html.contains("dict://example.org"));
    }
}

#[cfg(test)]
mod tag_search_tests {
    use super::matches_search_filter;

    #[test]
    fn matches_unicode_tags_across_case_and_normalization_forms() {
        assert!(matches_search_filter(
            "tag:gra\u{30a}",
            "",
            "",
            &["user-gr\u{00e5}".to_owned()],
        ));
        assert!(matches_search_filter(
            "tag:ÆBLE",
            "",
            "",
            &["user-æble".to_owned()],
        ));
    }
}
