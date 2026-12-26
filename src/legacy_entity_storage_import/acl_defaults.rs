use std::collections::BTreeSet;

use keel_core::{AccessMode, LegacyAclDefaultSnapshot, ObjectAclRule};
use sqlx::{PgPool, Postgres, Row, Transaction};

use super::access_mode_name;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LegacyWikiAclDefaultImportReport {
    pub defaults_inserted: usize,
    pub defaults_unchanged: usize,
}

#[derive(Debug)]
pub enum LegacyWikiAclDefaultImportError {
    InvalidSnapshot,
    MissingUsers { count: usize },
    MissingRoles { count: usize },
    MissingPermissions { count: usize },
    Conflict,
    Database(sqlx::Error),
}

impl std::fmt::Display for LegacyWikiAclDefaultImportError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidSnapshot => formatter.write_str("legacy Wiki ACL default is invalid"),
            Self::MissingUsers { count } => {
                write!(
                    formatter,
                    "{count} legacy Wiki ACL user targets are missing"
                )
            }
            Self::MissingRoles { count } => {
                write!(
                    formatter,
                    "{count} legacy Wiki ACL role targets are missing"
                )
            }
            Self::MissingPermissions { count } => {
                write!(
                    formatter,
                    "{count} legacy Wiki ACL permission targets are missing"
                )
            }
            Self::Conflict => formatter.write_str("legacy Wiki ACL default conflicts with target"),
            Self::Database(_) => formatter.write_str("Wiki ACL default database operation failed"),
        }
    }
}

impl std::error::Error for LegacyWikiAclDefaultImportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Database(error) => Some(error),
            _ => None,
        }
    }
}

impl From<sqlx::Error> for LegacyWikiAclDefaultImportError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

/// Import per-user defaults for the Wiki `wiki` data type.
/// Exact reruns are accepted; changed policy is rejected transactionally.
pub async fn import_legacy_wiki_acl_defaults(
    pool: &PgPool,
    defaults: &[LegacyAclDefaultSnapshot],
) -> Result<LegacyWikiAclDefaultImportReport, LegacyWikiAclDefaultImportError> {
    let mut identities = BTreeSet::new();
    let mut storage_ids = BTreeSet::new();
    let mut required_users = BTreeSet::new();
    let mut required_roles = BTreeSet::new();
    let mut required_permissions = BTreeSet::new();
    for default in defaults {
        if default.owner_id.is_empty()
            || default.data_type_id != "wiki"
            || !identities.insert(default.owner_id.as_str())
            || !storage_ids.insert(default.storage_id)
        {
            return Err(LegacyWikiAclDefaultImportError::InvalidSnapshot);
        }
        required_users.insert(default.owner_id.clone());
        if let Some(rules) = &default.rules {
            for rule in canonical_rules(rules)? {
                required_users.extend(rule.user_ids);
                if let Some(role_id) = rule.role_id {
                    required_roles.insert(role_id);
                }
                if let Some(permission_id) = rule.permission_id {
                    required_permissions.insert(permission_id);
                }
            }
        }
    }

    let mut transaction = pool.begin().await?;
    check_references(&mut transaction, "users", &required_users, |count| {
        LegacyWikiAclDefaultImportError::MissingUsers { count }
    })
    .await?;
    check_references(&mut transaction, "roles", &required_roles, |count| {
        LegacyWikiAclDefaultImportError::MissingRoles { count }
    })
    .await?;
    check_references(
        &mut transaction,
        "permissions",
        &required_permissions,
        |count| LegacyWikiAclDefaultImportError::MissingPermissions { count },
    )
    .await?;

    let mut report = LegacyWikiAclDefaultImportReport::default();
    for default in defaults {
        let existing = load_rules(&mut transaction, &default.owner_id).await?;
        let expected = match &default.rules {
            Some(rules) => canonical_rules(rules)?,
            None => Vec::new(),
        };
        if existing == expected {
            report.defaults_unchanged += 1;
            continue;
        }
        if !existing.is_empty() || expected.is_empty() {
            return Err(LegacyWikiAclDefaultImportError::Conflict);
        }
        for rule in &expected {
            let rule_id: i64 = sqlx::query_scalar(
                "INSERT INTO wiki_user_acl_defaults \
                 (owner_id, right_code, access_mode, role_id, permission_id) \
                 VALUES ($1, $2, $3, $4, $5) RETURNING id",
            )
            .bind(&default.owner_id)
            .bind(&rule.right)
            .bind(access_mode_name(&rule.mode))
            .bind(&rule.role_id)
            .bind(&rule.permission_id)
            .fetch_one(&mut *transaction)
            .await?;
            for user_id in &rule.user_ids {
                sqlx::query(
                    "INSERT INTO wiki_user_acl_default_users (rule_id, user_id) VALUES ($1, $2)",
                )
                .bind(rule_id)
                .bind(user_id)
                .execute(&mut *transaction)
                .await?;
            }
        }
        report.defaults_inserted += 1;
    }
    transaction.commit().await?;
    Ok(report)
}

async fn check_references<F>(
    transaction: &mut Transaction<'_, Postgres>,
    table: &'static str,
    required: &BTreeSet<String>,
    missing: F,
) -> Result<(), LegacyWikiAclDefaultImportError>
where
    F: FnOnce(usize) -> LegacyWikiAclDefaultImportError,
{
    if required.is_empty() {
        return Ok(());
    }
    let sql = match table {
        "users" => "SELECT id FROM users WHERE id = ANY($1) FOR KEY SHARE",
        "roles" => "SELECT id FROM roles WHERE id = ANY($1) FOR KEY SHARE",
        "permissions" => "SELECT id FROM permissions WHERE id = ANY($1) FOR KEY SHARE",
        _ => return Err(LegacyWikiAclDefaultImportError::InvalidSnapshot),
    };
    let requested = required.iter().cloned().collect::<Vec<_>>();
    let found = sqlx::query_scalar::<_, String>(sql)
        .bind(requested)
        .fetch_all(&mut **transaction)
        .await?;
    if found.len() != required.len() {
        return Err(missing(required.len().saturating_sub(found.len())));
    }
    Ok(())
}

fn canonical_rules(
    rules: &[ObjectAclRule],
) -> Result<Vec<ObjectAclRule>, LegacyWikiAclDefaultImportError> {
    if rules.is_empty() {
        return Err(LegacyWikiAclDefaultImportError::InvalidSnapshot);
    }
    let mut canonical = rules.to_vec();
    let mut rights = BTreeSet::new();
    for rule in &mut canonical {
        if !matches!(rule.right.as_str(), "r" | "w" | "x") || !rights.insert(rule.right.as_str()) {
            return Err(LegacyWikiAclDefaultImportError::InvalidSnapshot);
        }
        if rule.role_id.as_ref().is_some_and(String::is_empty)
            || rule.permission_id.as_ref().is_some_and(String::is_empty)
            || rule.user_ids.iter().any(String::is_empty)
        {
            return Err(LegacyWikiAclDefaultImportError::InvalidSnapshot);
        }
        rule.user_ids.sort();
        if rule.user_ids.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(LegacyWikiAclDefaultImportError::InvalidSnapshot);
        }
        let valid_targets = match &rule.mode {
            AccessMode::Role => rule.permission_id.is_none() && rule.user_ids.is_empty(),
            AccessMode::Permission => rule.role_id.is_none() && rule.user_ids.is_empty(),
            AccessMode::Users => rule.role_id.is_none() && rule.permission_id.is_none(),
            AccessMode::Private | AccessMode::Shared | AccessMode::Public | AccessMode::Inherit => {
                rule.role_id.is_none() && rule.permission_id.is_none() && rule.user_ids.is_empty()
            }
        };
        if !valid_targets {
            return Err(LegacyWikiAclDefaultImportError::InvalidSnapshot);
        }
    }
    canonical.sort_by(|left, right| left.right.cmp(&right.right));
    Ok(canonical)
}

async fn load_rules(
    transaction: &mut Transaction<'_, Postgres>,
    owner_id: &str,
) -> Result<Vec<ObjectAclRule>, LegacyWikiAclDefaultImportError> {
    let rows = sqlx::query(
        "SELECT rule.right_code, rule.access_mode, rule.role_id, rule.permission_id, \
         COALESCE(array_agg(target.user_id ORDER BY target.user_id) \
             FILTER (WHERE target.user_id IS NOT NULL), ARRAY[]::text[]) AS user_ids \
         FROM wiki_user_acl_defaults AS rule \
         LEFT JOIN wiki_user_acl_default_users AS target ON target.rule_id = rule.id \
         WHERE rule.owner_id = $1 \
         GROUP BY rule.id ORDER BY rule.right_code",
    )
    .bind(owner_id)
    .fetch_all(&mut **transaction)
    .await?;
    let mut rules = Vec::with_capacity(rows.len());
    for row in rows {
        let mode: String = row.try_get("access_mode")?;
        let rule = ObjectAclRule {
            right: row.try_get("right_code")?,
            mode: AccessMode::parse(&mode)
                .ok_or(LegacyWikiAclDefaultImportError::InvalidSnapshot)?,
            role_id: row.try_get("role_id")?,
            permission_id: row.try_get("permission_id")?,
            user_ids: row.try_get("user_ids")?,
        };
        rules.push(rule);
    }
    if rules.is_empty() {
        return Ok(rules);
    }
    canonical_rules(&rules)
}
