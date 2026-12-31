use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt,
};

use keel_core::{AccessMode, ObjectAclRule, legacy_wall_clock_timestamp_as_utc};
use sqlx::{PgPool, Row};

use super::{
    LegacyWikiDocumentSnapshot, LegacyWikiRevisionSnapshot, access_for_right, access_mode_name,
    rewrite_legacy_wiki_image_references,
};
use crate::api::image_file_refs;
use keel_mod_files::{
    FileRef, FilesProvider, LegacyFileSnapshot, LegacyFilesImportSnapshot, import_legacy_files,
};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LegacyWikiDocumentImportReport {
    pub inserted: usize,
    pub unchanged: usize,
    pub revisions_inserted: usize,
    pub revisions_unchanged: usize,
    pub image_links_inserted: usize,
    pub image_links_unchanged: usize,
    pub revision_image_links_inserted: usize,
    pub revision_image_links_unchanged: usize,
}

#[derive(Default, Clone, PartialEq, Eq)]
pub struct LegacyWikiImageImportReport {
    pub file_refs: BTreeMap<String, FileRef>,
    pub files_inserted: usize,
    pub files_unchanged: usize,
    pub payload_bytes_verified: u64,
}

impl fmt::Debug for LegacyWikiImageImportReport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LegacyWikiImageImportReport")
            .field("file_ref_count", &self.file_refs.len())
            .field("files_inserted", &self.files_inserted)
            .field("files_unchanged", &self.files_unchanged)
            .field("payload_bytes_verified", &self.payload_bytes_verified)
            .finish()
    }
}

pub enum LegacyWikiDocumentImportError {
    InvalidSnapshot { index: usize, field: &'static str },
    MissingUsers { count: usize },
    MissingRoles { count: usize },
    MissingPermissions { count: usize },
    Conflict { index: usize },
    Database(sqlx::Error),
}

impl fmt::Debug for LegacyWikiDocumentImportError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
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
                "legacy Wiki document import has {count} user references missing from the target"
            ),
            Self::MissingRoles { count } => write!(
                formatter,
                "legacy Wiki document import has {count} role references missing from the target"
            ),
            Self::MissingPermissions { count } => write!(
                formatter,
                "legacy Wiki document import has {count} permission references missing from the target"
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
    body: String,
    image_refs: Vec<FileRef>,
    tags: Vec<String>,
    revisions: Vec<PreparedRevision<'a>>,
    created_at_utc: String,
    updated_at_utc: String,
}

struct PreparedRevision<'a> {
    revision: &'a LegacyWikiRevisionSnapshot,
    body: String,
    image_refs: Vec<FileRef>,
    tags: Vec<String>,
    created_at_utc: String,
}

/// Validate a complete batch without connecting to or changing PostgreSQL.
pub fn validate_legacy_wiki_pages(
    documents: &[LegacyWikiDocumentSnapshot],
) -> Result<(), LegacyWikiDocumentImportError> {
    let hashes = documents
        .iter()
        .flat_map(|document| document.linked_image_hashes.iter().cloned())
        .collect::<BTreeSet<_>>();
    let image_refs = hashes
        .into_iter()
        .enumerate()
        .map(|(index, hash)| {
            let file_ref = FileRef::parse(&format!("{index:032x}"))
                .map_err(|_| invalid(0, "image references"))?;
            Ok((hash, file_ref))
        })
        .collect::<Result<BTreeMap<_, _>, LegacyWikiDocumentImportError>>()?;
    prepare_documents(documents, &image_refs).map(|_| ())
}

/// Validate pages against a complete legacy-image to Files reference mapping.
pub fn validate_legacy_wiki_pages_with_images(
    documents: &[LegacyWikiDocumentSnapshot],
    image_refs: &BTreeMap<String, FileRef>,
) -> Result<(), LegacyWikiDocumentImportError> {
    prepare_documents(documents, image_refs).map(|_| ())
}

/// Import legacy Wiki image payloads into Files and return opaque refs plus counts.
/// The Files importer owns blob publication, digests, and idempotent mappings.
pub async fn import_legacy_wiki_image_files(
    pool: &PgPool,
    source_key: &str,
    source_directory: impl AsRef<std::path::Path>,
    blob_directory: impl AsRef<std::path::Path>,
    images: &[super::LegacyWikiImageSnapshot],
) -> Result<LegacyWikiImageImportReport, keel_mod_files::LegacyFilesImportError> {
    if images.is_empty() {
        return Ok(LegacyWikiImageImportReport::default());
    }
    let snapshot = LegacyFilesImportSnapshot {
        files: images
            .iter()
            .map(|image| LegacyFileSnapshot {
                storage_id: image.storage_id,
                owner_id: image.owner_id.clone(),
                parent_storage_id: None,
                name: image.name.clone(),
                mime_type: Some(image.mime_type.clone()),
                mime_type_group: None,
                mime_subtype: None,
                size_bytes: Some(image.size_bytes),
                legacy_hash: Some(image.hash.clone()),
                created_at: Some(image.created.clone()),
                modified_at: None,
                expires_at: None,
                acl: Some("r:private;w:private".to_owned()),
                tags: Vec::new(),
                options: None,
                has_blob_payload: image.has_blob_payload,
                share_key_digest: None,
            })
            .collect(),
        folders: Vec::new(),
        shares: Vec::new(),
        skipped_ownerless_files: 0,
        skipped_ownerless_file_relationships: 0,
        skipped_ownerless_files_with_blob: 0,
        skipped_ownerless_file_shares: 0,
        skipped_multi_owner_files: 0,
        skipped_multi_owner_file_relationships: 0,
        skipped_multi_owner_files_with_blob: 0,
        skipped_multi_owner_file_shares: 0,
        skipped_root_folders: 0,
        skipped_root_folder_relationships: 0,
        skipped_root_folder_shares: 0,
        parent_relations_to_root_normalized: 0,
        unsupported_property_count: 0,
        unsupported_relation_count: 0,
        unsupported_items: Vec::new(),
        ignored_counts: Default::default(),
        ignored_items: Vec::new(),
    };
    let image_source_key = format!("{source_key}-wiki-images");
    let report = import_legacy_files(
        pool,
        &image_source_key,
        source_directory,
        blob_directory,
        &snapshot,
    )
    .await?;
    let files = FilesProvider::with_pool(pool.clone());
    let imported_file_refs = report.file_refs.values().cloned().collect::<Vec<_>>();
    files.mark_files_internal(&imported_file_refs).await?;
    let file_refs = images
        .iter()
        .map(|image| {
            report
                .file_refs
                .get(&image.storage_id)
                .cloned()
                .map(|file_ref| (image.hash.clone(), file_ref))
                .ok_or(keel_mod_files::LegacyFilesImportError::InvalidSnapshot {
                    storage_id: Some(image.storage_id),
                    cause: "wiki_image_file_ref_missing",
                })
        })
        .collect::<Result<BTreeMap<_, _>, _>>()?;
    Ok(LegacyWikiImageImportReport {
        file_refs,
        files_inserted: report.files_inserted,
        files_unchanged: report.files_unchanged,
        payload_bytes_verified: report.payload_bytes_verified,
    })
}

/// Import supported legacy Wiki documents as one idempotent database batch.
///
/// Existing pages are accepted only when every imported field matches; changed
/// records fail the transaction instead of overwriting newer target data.
pub async fn import_legacy_wiki_pages(
    pool: &PgPool,
    documents: &[LegacyWikiDocumentSnapshot],
) -> Result<LegacyWikiDocumentImportReport, LegacyWikiDocumentImportError> {
    import_legacy_wiki_pages_with_images(pool, documents, &BTreeMap::new()).await
}

/// Import supported legacy Wiki documents and persist their Files image links.
pub async fn import_legacy_wiki_pages_with_images(
    pool: &PgPool,
    documents: &[LegacyWikiDocumentSnapshot],
    image_refs: &BTreeMap<String, FileRef>,
) -> Result<LegacyWikiDocumentImportReport, LegacyWikiDocumentImportError> {
    let prepared = prepare_documents(documents, image_refs)?;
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
            users.extend(
                prepared
                    .document
                    .acl_rules
                    .iter()
                    .flat_map(|rule| rule.user_ids.iter().cloned()),
            );
            users.extend(prepared.revisions.iter().flat_map(|revision| {
                revision
                    .revision
                    .acl_rules
                    .iter()
                    .flat_map(|rule| rule.user_ids.iter().cloned())
            }));
            users
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let mut transaction = pool.begin().await?;
    if !image_refs.is_empty() {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext('keel.wiki.image_references'))")
            .execute(&mut *transaction)
            .await?;
        let file_refs = image_refs
            .values()
            .map(|file_ref| file_ref.as_str())
            .collect::<Vec<_>>();
        let found_file_refs = sqlx::query_scalar::<_, String>(
            "SELECT file_ref FROM files WHERE file_ref = ANY($1) \
             AND deleted_at IS NULL AND mime_type LIKE 'image/%' FOR KEY SHARE",
        )
        .bind(&file_refs)
        .fetch_all(&mut *transaction)
        .await?;
        if found_file_refs.len() != file_refs.len() {
            transaction.rollback().await?;
            return Err(LegacyWikiDocumentImportError::InvalidSnapshot {
                index: 1,
                field: "image file mapping",
            });
        }
    }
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
    let required_roles = prepared
        .iter()
        .flat_map(|prepared| {
            prepared
                .document
                .acl_rules
                .iter()
                .chain(
                    prepared
                        .revisions
                        .iter()
                        .flat_map(|revision| revision.revision.acl_rules.iter()),
                )
                .filter_map(|rule| rule.role_id.clone())
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let found_roles =
        sqlx::query_scalar::<_, String>("SELECT id FROM roles WHERE id = ANY($1) FOR KEY SHARE")
            .bind(&required_roles)
            .fetch_all(&mut *transaction)
            .await?;
    if found_roles.len() != required_roles.len() {
        transaction.rollback().await?;
        return Err(LegacyWikiDocumentImportError::MissingRoles {
            count: required_roles.len() - found_roles.len(),
        });
    }
    let required_permissions = prepared
        .iter()
        .flat_map(|prepared| {
            prepared
                .document
                .acl_rules
                .iter()
                .chain(
                    prepared
                        .revisions
                        .iter()
                        .flat_map(|revision| revision.revision.acl_rules.iter()),
                )
                .filter_map(|rule| rule.permission_id.clone())
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let found_permissions = sqlx::query_scalar::<_, String>(
        "SELECT id FROM permissions WHERE id = ANY($1) FOR KEY SHARE",
    )
    .bind(&required_permissions)
    .fetch_all(&mut *transaction)
    .await?;
    if found_permissions.len() != required_permissions.len() {
        transaction.rollback().await?;
        return Err(LegacyWikiDocumentImportError::MissingPermissions {
            count: required_permissions.len() - found_permissions.len(),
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
        .bind(&prepared.body)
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
            for rule in &document.acl_rules {
                insert_page_acl_rule(&mut transaction, &document.id, rule).await?;
            }
            for file_ref in &prepared.image_refs {
                sqlx::query("INSERT INTO wiki_page_files (page_id, file_ref) VALUES ($1, $2)")
                    .bind(&document.id)
                    .bind(file_ref.as_str())
                    .execute(&mut *transaction)
                    .await?;
                report.image_links_inserted += 1;
            }
            for revision in &prepared.revisions {
                let revision_id: i64 = sqlx::query_scalar(
                    "INSERT INTO wiki_revisions \
                     (page_id, title, body, tags, read_access, write_access, author_id, created_at) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8::timestamptz) RETURNING id",
                )
                .bind(&document.id)
                .bind(&revision.revision.title)
                .bind(&revision.body)
                .bind(&revision.tags)
                .bind(&revision.revision.read_access)
                .bind(&revision.revision.write_access)
                .bind(&revision.revision.author_id)
                .bind(&revision.created_at_utc)
                .fetch_one(&mut *transaction)
                .await?;
                for rule in &revision.revision.acl_rules {
                    insert_revision_acl_rule(&mut transaction, revision_id, rule).await?;
                }
                for file_ref in &revision.image_refs {
                    sqlx::query(
                        "INSERT INTO wiki_revision_files (revision_id, file_ref) VALUES ($1, $2)",
                    )
                    .bind(revision_id)
                    .bind(file_ref.as_str())
                    .execute(&mut *transaction)
                    .await?;
                    report.revision_image_links_inserted += 1;
                }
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
            || body != prepared.body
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
        let existing_page_acl = load_page_acl_rules(&mut transaction, &document.id).await?;
        if !acl_rules_match(&existing_page_acl, &document.acl_rules) {
            transaction.rollback().await?;
            return Err(LegacyWikiDocumentImportError::Conflict { index: index + 1 });
        }
        let expected_image_refs = prepared
            .image_refs
            .iter()
            .map(|file_ref| file_ref.as_str().to_owned())
            .collect::<BTreeSet<_>>();
        let existing_image_refs = sqlx::query_scalar::<_, String>(
            "SELECT file_ref FROM wiki_page_files WHERE page_id = $1 ORDER BY file_ref FOR UPDATE",
        )
        .bind(&document.id)
        .fetch_all(&mut *transaction)
        .await?
        .into_iter()
        .collect::<BTreeSet<_>>();
        if !existing_image_refs.is_subset(&expected_image_refs) {
            transaction.rollback().await?;
            return Err(LegacyWikiDocumentImportError::Conflict { index: index + 1 });
        }
        for file_ref in expected_image_refs.difference(&existing_image_refs) {
            let inserted = sqlx::query(
                "INSERT INTO wiki_page_files (page_id, file_ref) VALUES ($1, $2) \
                 ON CONFLICT (page_id, file_ref) DO NOTHING",
            )
            .bind(&document.id)
            .bind(file_ref)
            .execute(&mut *transaction)
            .await?
            .rows_affected()
                == 1;
            if inserted {
                report.image_links_inserted += 1;
            }
        }
        report.image_links_unchanged += existing_image_refs.len();
        let existing_revisions = sqlx::query(
            "SELECT id, title, body, tags, read_access, write_access, author_id, \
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
            let revision_id: i64 = existing.try_get("id")?;
            let existing_title: String = existing.try_get("title")?;
            let existing_body: String = existing.try_get("body")?;
            let existing_tags: Vec<String> = existing.try_get("tags")?;
            let existing_read_access: String = existing.try_get("read_access")?;
            let existing_write_access: String = existing.try_get("write_access")?;
            let existing_author_id: Option<String> = existing.try_get("author_id")?;
            let existing_created: String = existing.try_get("created")?;
            if existing_title != revision.revision.title
                || existing_body != revision.body
                || existing_tags != revision.tags
                || existing_read_access != revision.revision.read_access
                || existing_write_access != revision.revision.write_access
                || existing_author_id.as_deref() != Some(revision.revision.author_id.as_str())
                || existing_created != revision.revision.modified
            {
                transaction.rollback().await?;
                return Err(LegacyWikiDocumentImportError::Conflict { index: index + 1 });
            }
            let existing_revision_acl =
                load_revision_acl_rules(&mut transaction, revision_id).await?;
            if !acl_rules_match(&existing_revision_acl, &revision.revision.acl_rules) {
                transaction.rollback().await?;
                return Err(LegacyWikiDocumentImportError::Conflict { index: index + 1 });
            }
            let expected_revision_image_refs = revision
                .image_refs
                .iter()
                .map(|file_ref| file_ref.as_str().to_owned())
                .collect::<BTreeSet<_>>();
            let existing_revision_image_refs = sqlx::query_scalar::<_, String>(
                "SELECT file_ref FROM wiki_revision_files WHERE revision_id = $1 ORDER BY file_ref FOR UPDATE",
            )
            .bind(revision_id)
            .fetch_all(&mut *transaction)
            .await?
            .into_iter()
            .collect::<BTreeSet<_>>();
            if !existing_revision_image_refs.is_subset(&expected_revision_image_refs) {
                transaction.rollback().await?;
                return Err(LegacyWikiDocumentImportError::Conflict { index: index + 1 });
            }
            for file_ref in expected_revision_image_refs.difference(&existing_revision_image_refs) {
                let inserted = sqlx::query(
                    "INSERT INTO wiki_revision_files (revision_id, file_ref) VALUES ($1, $2) \
                     ON CONFLICT (revision_id, file_ref) DO NOTHING",
                )
                .bind(revision_id)
                .bind(file_ref)
                .execute(&mut *transaction)
                .await?
                .rows_affected()
                    == 1;
                if inserted {
                    report.revision_image_links_inserted += 1;
                }
            }
            report.revision_image_links_unchanged += existing_revision_image_refs.len();
        }
        report.revisions_unchanged += prepared.revisions.len();
        report.unchanged += 1;
    }

    transaction.commit().await?;
    Ok(report)
}

async fn insert_page_acl_rule(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    page_id: &str,
    rule: &ObjectAclRule,
) -> Result<(), sqlx::Error> {
    insert_acl_rule(
        transaction,
        "INSERT INTO wiki_page_acl_rules (page_id, right_code, access_mode, role_id, permission_id) \
         VALUES ($1, $2, $3, $4, $5) RETURNING id",
        "INSERT INTO wiki_page_acl_rule_users (rule_id, user_id) VALUES ($1, $2)",
        page_id,
        rule,
    )
    .await
}

async fn insert_revision_acl_rule(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    revision_id: i64,
    rule: &ObjectAclRule,
) -> Result<(), sqlx::Error> {
    let rule_id: i64 = sqlx::query_scalar(
        "INSERT INTO wiki_revision_acl_rules (revision_id, right_code, access_mode, role_id, permission_id) \
         VALUES ($1, $2, $3, $4, $5) RETURNING id",
    )
    .bind(revision_id)
    .bind(&rule.right)
    .bind(access_mode_name(&rule.mode))
    .bind(&rule.role_id)
    .bind(&rule.permission_id)
    .fetch_one(&mut **transaction)
    .await?;
    for user_id in &rule.user_ids {
        sqlx::query("INSERT INTO wiki_revision_acl_rule_users (rule_id, user_id) VALUES ($1, $2)")
            .bind(rule_id)
            .bind(user_id)
            .execute(&mut **transaction)
            .await?;
    }
    Ok(())
}

async fn insert_acl_rule(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    rule_sql: &'static str,
    user_sql: &'static str,
    object_id: &str,
    rule: &ObjectAclRule,
) -> Result<(), sqlx::Error> {
    let rule_id: i64 = sqlx::query_scalar(rule_sql)
        .bind(object_id)
        .bind(&rule.right)
        .bind(access_mode_name(&rule.mode))
        .bind(&rule.role_id)
        .bind(&rule.permission_id)
        .fetch_one(&mut **transaction)
        .await?;
    for user_id in &rule.user_ids {
        sqlx::query(user_sql)
            .bind(rule_id)
            .bind(user_id)
            .execute(&mut **transaction)
            .await?;
    }
    Ok(())
}

async fn load_page_acl_rules(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    page_id: &str,
) -> Result<Vec<ObjectAclRule>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT rules.right_code, rules.access_mode, rules.role_id, rules.permission_id, \
                COALESCE(array_agg(targets.user_id ORDER BY targets.user_id) \
                    FILTER (WHERE targets.user_id IS NOT NULL), ARRAY[]::text[]) AS user_ids \
         FROM wiki_page_acl_rules AS rules \
         LEFT JOIN wiki_page_acl_rule_users AS targets ON targets.rule_id = rules.id \
         WHERE rules.page_id = $1 GROUP BY rules.id ORDER BY rules.right_code",
    )
    .bind(page_id)
    .fetch_all(&mut **transaction)
    .await?;
    acl_rules_from_rows(rows)
}

async fn load_revision_acl_rules(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    revision_id: i64,
) -> Result<Vec<ObjectAclRule>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT rules.right_code, rules.access_mode, rules.role_id, rules.permission_id, \
                COALESCE(array_agg(targets.user_id ORDER BY targets.user_id) \
                    FILTER (WHERE targets.user_id IS NOT NULL), ARRAY[]::text[]) AS user_ids \
         FROM wiki_revision_acl_rules AS rules \
         LEFT JOIN wiki_revision_acl_rule_users AS targets ON targets.rule_id = rules.id \
         WHERE rules.revision_id = $1 GROUP BY rules.id ORDER BY rules.right_code",
    )
    .bind(revision_id)
    .fetch_all(&mut **transaction)
    .await?;
    acl_rules_from_rows(rows)
}

fn acl_rules_from_rows(
    rows: Vec<sqlx::postgres::PgRow>,
) -> Result<Vec<ObjectAclRule>, sqlx::Error> {
    rows.into_iter()
        .map(|row| {
            let mode: String = row.try_get("access_mode")?;
            Ok(ObjectAclRule {
                right: row.try_get("right_code")?,
                mode: AccessMode::parse(&mode).ok_or_else(|| {
                    sqlx::Error::Protocol("stored Wiki ACL mode is invalid".to_owned())
                })?,
                role_id: row.try_get("role_id")?,
                permission_id: row.try_get("permission_id")?,
                user_ids: row.try_get("user_ids")?,
            })
        })
        .collect()
}

fn acl_rules_match(left: &[ObjectAclRule], right: &[ObjectAclRule]) -> bool {
    let canonical = |rules: &[ObjectAclRule]| {
        let mut rules = rules.to_vec();
        for rule in &mut rules {
            rule.user_ids.sort();
            rule.user_ids.dedup();
        }
        rules.sort_by(|left, right| left.right.cmp(&right.right));
        rules
    };
    canonical(left) == canonical(right)
}

fn validate_acl_rules(
    rules: &[ObjectAclRule],
    index: usize,
    field: &'static str,
) -> Result<(), LegacyWikiDocumentImportError> {
    let mut rights = BTreeSet::new();
    for rule in rules {
        if !matches!(rule.right.as_str(), "r" | "w" | "x") || !rights.insert(&rule.right) {
            return Err(invalid(index, field));
        }
        let valid_targets = match rule.mode {
            AccessMode::Role => {
                rule.permission_id.is_none()
                    && rule.user_ids.is_empty()
                    && rule.role_id.as_ref().is_none_or(|value| !value.is_empty())
            }
            AccessMode::Permission => {
                rule.role_id.is_none()
                    && rule.user_ids.is_empty()
                    && rule
                        .permission_id
                        .as_ref()
                        .is_none_or(|value| !value.is_empty())
            }
            AccessMode::Users => {
                rule.role_id.is_none()
                    && rule.permission_id.is_none()
                    && rule.user_ids.iter().all(|value| !value.is_empty())
                    && rule.user_ids.iter().collect::<BTreeSet<_>>().len() == rule.user_ids.len()
            }
            AccessMode::Private | AccessMode::Shared | AccessMode::Public | AccessMode::Inherit => {
                rule.role_id.is_none() && rule.permission_id.is_none() && rule.user_ids.is_empty()
            }
        };
        if !valid_targets {
            return Err(invalid(index, field));
        }
    }
    Ok(())
}

fn prepare_documents<'a>(
    documents: &'a [LegacyWikiDocumentSnapshot],
    image_refs: &BTreeMap<String, FileRef>,
) -> Result<Vec<PreparedDocument<'a>>, LegacyWikiDocumentImportError> {
    let referenced_hashes = documents
        .iter()
        .flat_map(|document| document.linked_image_hashes.iter().cloned())
        .collect::<BTreeSet<_>>();
    let mapped_hashes = image_refs.keys().cloned().collect::<BTreeSet<_>>();
    let unique_refs = image_refs
        .values()
        .map(FileRef::as_str)
        .collect::<BTreeSet<_>>();
    if referenced_hashes != mapped_hashes || unique_refs.len() != image_refs.len() {
        return Err(invalid(0, "image mapping"));
    }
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
        let mut unique_image_hashes = BTreeSet::new();
        for hash in &document.linked_image_hashes {
            if hash.is_empty()
                || !hash.bytes().all(|byte| byte.is_ascii_alphanumeric())
                || !unique_image_hashes.insert(hash.as_str())
            {
                return Err(invalid(index, "image references"));
            }
        }
        let body = rewrite_legacy_wiki_image_references(&document.body, image_refs)
            .map_err(|_| invalid(index, "image references"))?;
        let page_image_refs =
            image_file_refs(&body).map_err(|_| invalid(index, "image references"))?;
        if body.len() > 1_000_000 {
            return Err(invalid(index, "body"));
        }
        if document.owner_id.is_empty() || document.author_id.is_empty() {
            return Err(invalid(index, "owner or author"));
        }
        validate_acl_rules(&document.acl_rules, index, "access")?;
        if document.read_access != access_for_right(&document.acl_rules, "r")
            || document.write_access != access_for_right(&document.acl_rules, "w")
        {
            return Err(invalid(index, "access"));
        }
        if document.tags.len() > 100 {
            return Err(invalid(index, "tags"));
        }
        let mut unique_tags = BTreeSet::new();
        for tag in &document.tags {
            if tag.is_empty()
                || tag.len() > 100
                || crate::tags::canonicalize_user_tag(tag).as_deref() != Some(tag.as_str())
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
            let body = rewrite_legacy_wiki_image_references(&revision.body, image_refs)
                .map_err(|_| invalid(index, "revision image references"))?;
            let revision_image_refs =
                image_file_refs(&body).map_err(|_| invalid(index, "revision image references"))?;
            if body.len() > 1_000_000 {
                return Err(invalid(index, "revision content"));
            }
            if revision.author_id.is_empty() {
                return Err(invalid(index, "revision author"));
            }
            validate_acl_rules(&revision.acl_rules, index, "revision access")?;
            if revision.read_access != access_for_right(&revision.acl_rules, "r")
                || revision.write_access != access_for_right(&revision.acl_rules, "w")
            {
                return Err(invalid(index, "revision access"));
            }
            let mut revision_tags = BTreeSet::new();
            for tag in &revision.tags {
                if tag.is_empty()
                    || tag.len() > 100
                    || crate::tags::canonicalize_user_tag(tag).as_deref() != Some(tag.as_str())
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
                body,
                image_refs: revision_image_refs,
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
            body,
            image_refs: page_image_refs,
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
