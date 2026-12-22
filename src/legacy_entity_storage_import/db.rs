use std::{collections::BTreeSet, error::Error, fmt};

use keel_core::legacy_wall_clock_timestamp_as_utc;
use sqlx::{PgPool, Row};

use super::{LegacyWikiDocumentSnapshot, LegacyWikiRevisionSnapshot};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LegacyWikiDocumentImportReport {
    pub inserted: usize,
    pub unchanged: usize,
    pub revisions_inserted: usize,
    pub revisions_unchanged: usize,
}

#[derive(Debug)]
pub enum LegacyWikiDocumentImportError {
    InvalidSnapshot { index: usize, field: &'static str },
    MissingUsers { count: usize },
    Conflict { index: usize },
    Database(sqlx::Error),
}

impl fmt::Display for LegacyWikiDocumentImportError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSnapshot { index, field } => {
                write!(
                    formatter,
                    "legacy Wiki document record {index} has invalid {field}"
                )
            }
            Self::MissingUsers { count } => write!(
                formatter,
                "legacy Wiki document import has {count} owner/author references missing from the target"
            ),
            Self::Conflict { index } => write!(
                formatter,
                "legacy Wiki document record {index} conflicts with an existing page"
            ),
            Self::Database(_) => {
                formatter.write_str("Wiki document import database operation failed")
            }
        }
    }
}

impl Error for LegacyWikiDocumentImportError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Database(error) => Some(error),
            _ => None,
        }
    }
}

impl From<sqlx::Error> for LegacyWikiDocumentImportError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

struct PreparedDocument<'a> {
    document: &'a LegacyWikiDocumentSnapshot,
    tags: Vec<String>,
    revisions: Vec<PreparedRevision<'a>>,
    created_at_utc: String,
    updated_at_utc: String,
}

struct PreparedRevision<'a> {
    revision: &'a LegacyWikiRevisionSnapshot,
    tags: Vec<String>,
    created_at_utc: String,
}

/// Validate a complete batch without connecting to or changing PostgreSQL.
pub fn validate_legacy_wiki_pages(
    documents: &[LegacyWikiDocumentSnapshot],
) -> Result<(), LegacyWikiDocumentImportError> {
    prepare_documents(documents).map(|_| ())
}

/// Import supported legacy Wiki documents as one idempotent database batch.
///
/// Existing pages are accepted only when every imported field matches; changed
/// records fail the transaction instead of overwriting newer target data.
pub async fn import_legacy_wiki_pages(
    pool: &PgPool,
    documents: &[LegacyWikiDocumentSnapshot],
) -> Result<LegacyWikiDocumentImportReport, LegacyWikiDocumentImportError> {
    let prepared = prepare_documents(documents)?;
    if prepared.is_empty() {
        return Ok(LegacyWikiDocumentImportReport::default());
    }

    let required_users = prepared
        .iter()
        .flat_map(|prepared| {
            let mut users = vec![
                prepared.document.owner_id.clone(),
                prepared.document.author_id.clone(),
            ];
            users.extend(
                prepared
                    .revisions
                    .iter()
                    .map(|revision| revision.revision.author_id.clone()),
            );
            users
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let mut transaction = pool.begin().await?;
    let found_users =
        sqlx::query_scalar::<_, String>("SELECT id FROM users WHERE id = ANY($1) FOR KEY SHARE")
            .bind(&required_users)
            .fetch_all(&mut *transaction)
            .await?;
    if found_users.len() != required_users.len() {
        transaction.rollback().await?;
        return Err(LegacyWikiDocumentImportError::MissingUsers {
            count: required_users.len() - found_users.len(),
        });
    }

    let mut report = LegacyWikiDocumentImportReport::default();
    for (index, prepared) in prepared.iter().enumerate() {
        let document = prepared.document;
        let inserted = sqlx::query(
            "INSERT INTO wiki_pages \
             (id, title, body, tags, owner_id, author_id, read_access, write_access, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9::timestamptz, $10::timestamptz) \
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(&document.id)
        .bind(&document.title)
        .bind(&document.body)
        .bind(&prepared.tags)
        .bind(&document.owner_id)
        .bind(&document.author_id)
        .bind(&document.read_access)
        .bind(&document.write_access)
        .bind(&prepared.created_at_utc)
        .bind(&prepared.updated_at_utc)
        .execute(&mut *transaction)
        .await?
        .rows_affected()
            == 1;
        if inserted {
            report.inserted += 1;
            for revision in &prepared.revisions {
                sqlx::query(
                    "INSERT INTO wiki_revisions \
                     (page_id, title, body, tags, read_access, write_access, author_id, created_at) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8::timestamptz)",
                )
                .bind(&document.id)
                .bind(&revision.revision.title)
                .bind(&revision.revision.body)
                .bind(&revision.tags)
                .bind(&revision.revision.read_access)
                .bind(&revision.revision.write_access)
                .bind(&revision.revision.author_id)
                .bind(&revision.created_at_utc)
                .execute(&mut *transaction)
                .await?;
            }
            report.revisions_inserted += prepared.revisions.len();
            continue;
        }

        let existing = sqlx::query(
            "SELECT title, body, tags, owner_id, author_id, read_access, write_access, \
             to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS') AS created, \
             to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS') AS modified \
             FROM wiki_pages WHERE id = $1 FOR UPDATE",
        )
        .bind(&document.id)
        .fetch_optional(&mut *transaction)
        .await?;
        let Some(existing) = existing else {
            transaction.rollback().await?;
            return Err(LegacyWikiDocumentImportError::Conflict { index: index + 1 });
        };
        let title: String = existing.try_get("title")?;
        let body: String = existing.try_get("body")?;
        let tags: Vec<String> = existing.try_get("tags")?;
        let owner_id: Option<String> = existing.try_get("owner_id")?;
        let author_id: Option<String> = existing.try_get("author_id")?;
        let read_access: String = existing.try_get("read_access")?;
        let write_access: String = existing.try_get("write_access")?;
        let created: String = existing.try_get("created")?;
        let modified: String = existing.try_get("modified")?;
        if title != document.title
            || body != document.body
            || tags != prepared.tags
            || owner_id.as_deref() != Some(document.owner_id.as_str())
            || author_id.as_deref() != Some(document.author_id.as_str())
            || read_access != document.read_access
            || write_access != document.write_access
            || created != document.created
            || modified != document.modified
        {
            transaction.rollback().await?;
            return Err(LegacyWikiDocumentImportError::Conflict { index: index + 1 });
        }
        let existing_revisions = sqlx::query(
            "SELECT title, body, tags, read_access, write_access, author_id, \
             to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS') AS created \
             FROM wiki_revisions WHERE page_id = $1 ORDER BY created_at, id FOR UPDATE",
        )
        .bind(&document.id)
        .fetch_all(&mut *transaction)
        .await?;
        if existing_revisions.len() != prepared.revisions.len() {
            transaction.rollback().await?;
            return Err(LegacyWikiDocumentImportError::Conflict { index: index + 1 });
        }
        for (existing, revision) in existing_revisions.iter().zip(&prepared.revisions) {
            let existing_title: String = existing.try_get("title")?;
            let existing_body: String = existing.try_get("body")?;
            let existing_tags: Vec<String> = existing.try_get("tags")?;
            let existing_read_access: String = existing.try_get("read_access")?;
            let existing_write_access: String = existing.try_get("write_access")?;
            let existing_author_id: Option<String> = existing.try_get("author_id")?;
            let existing_created: String = existing.try_get("created")?;
            if existing_title != revision.revision.title
                || existing_body != revision.revision.body
                || existing_tags != revision.tags
                || existing_read_access != revision.revision.read_access
                || existing_write_access != revision.revision.write_access
                || existing_author_id.as_deref() != Some(revision.revision.author_id.as_str())
                || existing_created != revision.revision.modified
            {
                transaction.rollback().await?;
                return Err(LegacyWikiDocumentImportError::Conflict { index: index + 1 });
            }
        }
        report.revisions_unchanged += prepared.revisions.len();
        report.unchanged += 1;
    }

    transaction.commit().await?;
    Ok(report)
}

fn prepare_documents(
    documents: &[LegacyWikiDocumentSnapshot],
) -> Result<Vec<PreparedDocument<'_>>, LegacyWikiDocumentImportError> {
    let mut page_ids = BTreeSet::new();
    let mut prepared = Vec::with_capacity(documents.len());
    for (index, document) in documents.iter().enumerate() {
        if document.id.is_empty()
            || document.id.len() > 255
            || crate::api::normalize_page_id(&document.id) != document.id
            || !page_ids.insert(document.id.as_str())
        {
            return Err(invalid(index, "id"));
        }
        if document.title.len() > 512 {
            return Err(invalid(index, "title"));
        }
        if document.body.len() > 1_000_000 {
            return Err(invalid(index, "body"));
        }
        if document.owner_id.is_empty() || document.author_id.is_empty() {
            return Err(invalid(index, "owner or author"));
        }
        if !matches!(
            (
                document.read_access.as_str(),
                document.write_access.as_str()
            ),
            ("private", "private") | ("shared", "shared")
        ) {
            return Err(invalid(index, "access"));
        }
        if document.tags.len() > 100 {
            return Err(invalid(index, "tags"));
        }
        let mut unique_tags = BTreeSet::new();
        for tag in &document.tags {
            if tag.is_empty()
                || tag.len() > 100
                || tag != &tag.to_ascii_lowercase()
                || !tag
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
                || !unique_tags.insert(tag.as_str())
            {
                return Err(invalid(index, "tags"));
            }
        }
        let created_at_utc = legacy_wall_clock_timestamp_as_utc(&document.created)
            .ok_or_else(|| invalid(index, "created"))?;
        let updated_at_utc = legacy_wall_clock_timestamp_as_utc(&document.modified)
            .ok_or_else(|| invalid(index, "modified"))?;
        if document.revisions.len() > 10_000 {
            return Err(invalid(index, "revisions"));
        }
        let mut revisions = Vec::with_capacity(document.revisions.len());
        for revision in &document.revisions {
            if revision.title.len() > 512 || revision.body.len() > 1_000_000 {
                return Err(invalid(index, "revision content"));
            }
            if revision.author_id.is_empty() {
                return Err(invalid(index, "revision author"));
            }
            if !matches!(
                (
                    revision.read_access.as_str(),
                    revision.write_access.as_str()
                ),
                ("private", "private") | ("shared", "shared")
            ) {
                return Err(invalid(index, "revision access"));
            }
            let mut revision_tags = BTreeSet::new();
            for tag in &revision.tags {
                if tag.is_empty()
                    || tag.len() > 100
                    || tag != &tag.to_ascii_lowercase()
                    || !tag
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
                    || !revision_tags.insert(tag.as_str())
                {
                    return Err(invalid(index, "revision tags"));
                }
            }
            let created_at_utc = legacy_wall_clock_timestamp_as_utc(&revision.modified)
                .ok_or_else(|| invalid(index, "revision modified"))?;
            let mut tags = revision
                .tags
                .iter()
                .map(|tag| format!("user-{tag}"))
                .collect::<Vec<_>>();
            tags.sort();
            revisions.push(PreparedRevision {
                revision,
                tags,
                created_at_utc,
            });
        }
        let mut tags = document
            .tags
            .iter()
            .map(|tag| format!("user-{tag}"))
            .collect::<Vec<_>>();
        tags.sort();
        prepared.push(PreparedDocument {
            document,
            tags,
            revisions,
            created_at_utc,
            updated_at_utc,
        });
    }
    Ok(prepared)
}

fn invalid(index: usize, field: &'static str) -> LegacyWikiDocumentImportError {
    LegacyWikiDocumentImportError::InvalidSnapshot {
        index: index + 1,
        field,
    }
}
