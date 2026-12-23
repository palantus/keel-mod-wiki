use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, patch},
};
use keel_core::{AppState, AuthenticatedUser, ObjectAcl, ObjectAclRule, parse_legacy_object_acl};
use serde_json::{Value, json};
use sqlx::{Postgres, Row, Transaction};

use super::{api_error, unavailable};

const DEFAULT_ACL: &str = "r:shared;w:shared";

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/acl/wiki/{id}", get(get_acl).patch(update_acl))
        .route("/acl/wiki/default", patch(update_default))
        .route("/acl/wiki/{id}/share", get(get_shares).post(create_share))
        .route(
            "/acl/wiki/{id}/share/{share_id}",
            patch(update_share).delete(delete_share),
        )
}

pub(super) fn parse_acl(
    owner_id: Option<&str>,
    source: Option<&str>,
) -> Result<ObjectAcl, Response> {
    parse_legacy_object_acl(owner_id, source, DEFAULT_ACL)
        .map_err(|_| api_error(StatusCode::BAD_REQUEST, "Invalid Wiki ACL"))
}

fn require_signed_in(user: &AuthenticatedUser) -> Result<(), Response> {
    if user.id == "guest" {
        Err(api_error(StatusCode::FORBIDDEN, "Authentication required"))
    } else {
        Ok(())
    }
}

async fn load_page_acl(
    pool: &sqlx::PgPool,
    page_id: &str,
) -> Result<Option<ObjectAcl>, sqlx::Error> {
    let Some(owner_id) =
        sqlx::query_scalar::<_, Option<String>>("SELECT owner_id FROM wiki_pages WHERE id = $1")
            .bind(page_id)
            .fetch_optional(pool)
            .await?
    else {
        return Ok(None);
    };
    let rows = sqlx::query(
        "SELECT rules.right_code, rules.access_mode, rules.role_id, rules.permission_id, \
                COALESCE(array_agg(targets.user_id) FILTER (WHERE targets.user_id IS NOT NULL), ARRAY[]::text[]) AS user_ids \
         FROM wiki_page_acl_rules AS rules \
         LEFT JOIN wiki_page_acl_rule_users AS targets ON targets.rule_id = rules.id \
         WHERE rules.page_id = $1 \
         GROUP BY rules.id ORDER BY rules.right_code",
    )
    .bind(page_id)
    .fetch_all(pool)
    .await?;
    Ok(Some(acl_from_rows(owner_id.as_deref(), rows)?))
}

fn acl_from_rows(
    owner_id: Option<&str>,
    rows: Vec<sqlx::postgres::PgRow>,
) -> Result<ObjectAcl, sqlx::Error> {
    let mut fragments = Vec::new();
    for row in rows {
        let right: String = row.try_get("right_code")?;
        let mode: String = row.try_get("access_mode")?;
        let role: Option<String> = row.try_get("role_id")?;
        let permission: Option<String> = row.try_get("permission_id")?;
        let users: Vec<String> = row.try_get("user_ids")?;
        let value = match mode.as_str() {
            "role" => format!("role:{}", role.unwrap_or_default()),
            "permission" => format!("permission:{}", permission.unwrap_or_default()),
            "users" => format!("users:{}", users.join(",")),
            _ => mode,
        };
        fragments.push(format!("{right}:{value}"));
    }
    let legacy = fragments.join(";");
    parse_legacy_object_acl(owner_id, Some(&legacy), DEFAULT_ACL)
        .map_err(|_| sqlx::Error::Protocol("stored Wiki ACL is invalid".to_owned()))
}

async fn replace_page_acl(
    transaction: &mut Transaction<'_, Postgres>,
    page_id: &str,
    acl: &ObjectAcl,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM wiki_page_acl_rules WHERE page_id = $1")
        .bind(page_id)
        .execute(&mut **transaction)
        .await?;
    for rule in &acl.rules {
        insert_page_rule(transaction, page_id, rule).await?;
    }
    let access_mode = |right: &str| {
        acl.rules
            .iter()
            .find(|rule| rule.right == right)
            .map(|rule| format!("{:?}", rule.mode).to_lowercase())
            .unwrap_or_else(|| "private".to_owned())
    };
    sqlx::query("UPDATE wiki_pages SET read_access = $2, write_access = $3 WHERE id = $1")
        .bind(page_id)
        .bind(access_mode("r"))
        .bind(access_mode("w"))
        .execute(&mut **transaction)
        .await?;
    Ok(())
}

async fn insert_page_rule(
    transaction: &mut Transaction<'_, Postgres>,
    page_id: &str,
    rule: &ObjectAclRule,
) -> Result<(), sqlx::Error> {
    let mode = format!("{:?}", rule.mode).to_lowercase();
    let rule_id: i64 = sqlx::query_scalar(
        "INSERT INTO wiki_page_acl_rules (page_id, right_code, access_mode, role_id, permission_id) \
         VALUES ($1, $2, $3, $4, $5) RETURNING id",
    )
    .bind(page_id)
    .bind(&rule.right)
    .bind(mode)
    .bind(&rule.role_id)
    .bind(&rule.permission_id)
    .fetch_one(&mut **transaction)
    .await?;
    for user_id in &rule.user_ids {
        sqlx::query("INSERT INTO wiki_page_acl_rule_users (rule_id, user_id) VALUES ($1, $2)")
            .bind(rule_id)
            .bind(user_id)
            .execute(&mut **transaction)
            .await?;
    }
    Ok(())
}

fn acl_json(acl: &ObjectAcl, user: &AuthenticatedUser, shares: Value) -> Value {
    let rule = |right: &str| {
        let Some(rule) = acl.rules.iter().find(|rule| rule.right == right) else {
            return json!({"access": "private"});
        };
        let access = format!("{:?}", rule.mode).to_lowercase();
        let mut value = json!({"access": access});
        if let Some(object) = value.as_object_mut() {
            if let Some(role) = &rule.role_id {
                object.insert("role".to_owned(), json!(role));
            }
            if let Some(permission) = &rule.permission_id {
                object.insert("permission".to_owned(), json!(permission));
            }
            if rule.mode == keel_core::AccessMode::Users {
                object.insert("users".to_owned(), json!(rule.user_ids));
            }
        }
        value
    };
    json!({
        "owner": acl.owner_id,
        "canEdit": user.id != "guest" && (acl.owner_id.as_deref() == Some(user.id.as_str()) || is_admin(user)),
        "read": rule("r"),
        "write": rule("w"),
        "execute": acl.rules.iter().any(|rule| rule.right == "x").then(|| rule("x")),
        "supportInheritance": false,
        "shares": shares
    })
}

fn is_admin(user: &AuthenticatedUser) -> bool {
    user.permissions
        .iter()
        .any(|permission| permission == "admin")
}

async fn get_acl(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(page_id): Path<String>,
) -> Result<Json<Value>, Response> {
    let acl = load_page_acl(&state.pool, &page_id)
        .await
        .map_err(|_| unavailable())?
        .ok_or_else(|| StatusCode::NOT_FOUND.into_response())?;
    if !acl.has_access(&user, "r", &[], &[]) && !is_admin(&user) {
        return Err(api_error(StatusCode::FORBIDDEN, "Wiki page access denied"));
    }
    let shares = if user.id == "guest" {
        json!([])
    } else {
        owned_shares(&state, &page_id, &user.id).await?
    };
    Ok(Json(acl_json(&acl, &user, shares)))
}

async fn update_acl(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(page_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Response> {
    require_signed_in(&user)?;
    let current = load_page_acl(&state.pool, &page_id)
        .await
        .map_err(|_| unavailable())?
        .ok_or_else(|| StatusCode::NOT_FOUND.into_response())?;
    if current.owner_id.as_deref() != Some(user.id.as_str()) && !is_admin(&user) {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "Only owner and admin can change ACL",
        ));
    }
    let requested = body.get("acl").and_then(Value::as_str);
    if body.get("acl").is_some() && requested.is_none() {
        return Err(api_error(StatusCode::BAD_REQUEST, "Invalid Wiki ACL"));
    }
    let acl = if let Some(source) = requested {
        parse_acl(current.owner_id.as_deref(), Some(source))?
    } else {
        current
    };
    let mut transaction = state.pool.begin().await.map_err(|_| unavailable())?;
    replace_page_acl(&mut transaction, &page_id, &acl)
        .await
        .map_err(|_| unavailable())?;
    if is_admin(&user)
        && let Some(owner) = body.get("owner").and_then(Value::as_str)
    {
        let changed = sqlx::query("UPDATE wiki_pages SET owner_id = $2 WHERE id = $1")
            .bind(&page_id)
            .bind(owner)
            .execute(&mut *transaction)
            .await
            .map_err(|_| unavailable())?;
        if changed.rows_affected() != 1 {
            return Err(api_error(StatusCode::BAD_REQUEST, "Invalid new owner id"));
        }
    }
    transaction.commit().await.map_err(|_| unavailable())?;
    let acl = load_page_acl(&state.pool, &page_id)
        .await
        .map_err(|_| unavailable())?
        .ok_or_else(|| StatusCode::NOT_FOUND.into_response())?;
    let shares = owned_shares(&state, &page_id, &user.id).await?;
    Ok(Json(acl_json(&acl, &user, shares)))
}

async fn update_default(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Response> {
    require_signed_in(&user)?;
    let Some(source) = body.get("acl").and_then(Value::as_str) else {
        return Err(api_error(StatusCode::BAD_REQUEST, "Invalid Wiki ACL"));
    };
    if source.is_empty() || source.len() > 100 {
        return Err(api_error(StatusCode::BAD_REQUEST, "Invalid Wiki ACL"));
    }
    let acl = parse_acl(Some(&user.id), Some(source))?;
    let mut transaction = state.pool.begin().await.map_err(|_| unavailable())?;
    sqlx::query("DELETE FROM wiki_user_acl_defaults WHERE owner_id = $1")
        .bind(&user.id)
        .execute(&mut *transaction)
        .await
        .map_err(|_| unavailable())?;
    for rule in &acl.rules {
        insert_default_rule(&mut transaction, &user.id, rule)
            .await
            .map_err(|_| unavailable())?;
    }
    transaction.commit().await.map_err(|_| unavailable())?;
    Ok(Json(json!({"success": true})))
}

async fn insert_default_rule(
    transaction: &mut Transaction<'_, Postgres>,
    owner_id: &str,
    rule: &ObjectAclRule,
) -> Result<(), sqlx::Error> {
    let mode = format!("{:?}", rule.mode).to_lowercase();
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO wiki_user_acl_defaults (owner_id, right_code, access_mode, role_id, permission_id) \
         VALUES ($1, $2, $3, $4, $5) RETURNING id",
    )
    .bind(owner_id)
    .bind(&rule.right)
    .bind(mode)
    .bind(&rule.role_id)
    .bind(&rule.permission_id)
    .fetch_one(&mut **transaction)
    .await?;
    for target in &rule.user_ids {
        sqlx::query("INSERT INTO wiki_user_acl_default_users (rule_id, user_id) VALUES ($1, $2)")
            .bind(id)
            .bind(target)
            .execute(&mut **transaction)
            .await?;
    }
    Ok(())
}

async fn load_owned_shares(
    state: &AppState,
    page_id: &str,
    user_id: &str,
) -> Result<Value, Response> {
    let rows = sqlx::query(
        "SELECT shares.id, shares.name, shares.rights, shares.share_key \
         FROM wiki_shares AS shares JOIN wiki_page_shares AS links ON links.share_id = shares.id \
         WHERE links.page_id = $1 AND shares.owner_id = $2 ORDER BY shares.id",
    )
    .bind(page_id)
    .bind(user_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|_| unavailable())?;
    let values = rows.into_iter().map(|row| {
        let id: i64 = row.try_get("id").unwrap_or_default();
        let name: String = row.try_get("name").unwrap_or_default();
        let rights: String = row.try_get("rights").unwrap_or_default();
        let key: String = row.try_get("share_key").unwrap_or_default();
        json!({"id": id.to_string(), "name": name, "owner": user_id, "key": key,
            "rights": {"read": rights.contains('r'), "write": rights.contains('w'), "execute": rights.contains('x')},
            "url": format!("{}/wiki/{page_id}?shareKey={key}", state.public_urls.site_url)})
    }).collect::<Vec<_>>();
    Ok(json!(values))
}

async fn owned_shares(state: &AppState, page_id: &str, user_id: &str) -> Result<Value, Response> {
    load_owned_shares(state, page_id, user_id).await
}

async fn get_shares(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(page_id): Path<String>,
) -> Result<Json<Value>, Response> {
    let acl = load_page_acl(&state.pool, &page_id)
        .await
        .map_err(|_| unavailable())?
        .ok_or_else(|| StatusCode::NOT_FOUND.into_response())?;
    if !acl.has_access(&user, "w", &[], &[]) && !is_admin(&user) {
        return Err(api_error(StatusCode::FORBIDDEN, "Wiki page access denied"));
    }
    Ok(Json(if user.id == "guest" {
        json!([])
    } else {
        owned_shares(&state, &page_id, &user.id).await?
    }))
}

async fn can_share_page(
    state: &AppState,
    user: &AuthenticatedUser,
    page_id: &str,
) -> Result<ObjectAcl, Response> {
    let acl = load_page_acl(&state.pool, page_id)
        .await
        .map_err(|_| unavailable())?
        .ok_or_else(|| StatusCode::NOT_FOUND.into_response())?;
    if !acl.has_access(user, "w", &[], &[]) && !is_admin(user) {
        return Err(api_error(StatusCode::FORBIDDEN, "Wiki page access denied"));
    }
    Ok(acl)
}

fn normalize_rights(rights: &str) -> String {
    rights
        .to_lowercase()
        .chars()
        .filter(|right| matches!(right, 'r' | 'w' | 'x'))
        .collect()
}

async fn create_share(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(page_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Response> {
    require_signed_in(&user)?;
    let acl = can_share_page(&state, &user, &page_id).await?;
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or("share");
    if name.len() > 255 {
        return Err(api_error(StatusCode::BAD_REQUEST, "Share name is too long"));
    }
    let rights = body
        .get("rights")
        .and_then(Value::as_str)
        .map(normalize_rights)
        .filter(|rights| !rights.is_empty())
        .unwrap_or_else(|| "r".to_owned());
    let mut transaction = state.pool.begin().await.map_err(|_| unavailable())?;
    let key: String = sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(&mut *transaction)
        .await
        .map_err(|_| unavailable())?;
    let id: i64 = sqlx::query_scalar("INSERT INTO wiki_shares(owner_id, name, share_key, rights) VALUES ($1,$2,$3,$4) RETURNING id")
        .bind(&user.id).bind(name).bind(&key).bind(&rights).fetch_one(&mut *transaction).await.map_err(|_| unavailable())?;
    sqlx::query("INSERT INTO wiki_page_shares(page_id, share_id) VALUES ($1,$2)")
        .bind(&page_id)
        .bind(id)
        .execute(&mut *transaction)
        .await
        .map_err(|_| unavailable())?;
    transaction.commit().await.map_err(|_| unavailable())?;
    let _ = acl;
    Ok(Json(share_json(
        id,
        name,
        &user.id,
        &key,
        &rights,
        &state.public_urls.site_url,
        &page_id,
    )))
}

fn share_json(
    id: i64,
    name: &str,
    owner: &str,
    key: &str,
    rights: &str,
    site_url: &str,
    page_id: &str,
) -> Value {
    json!({"id": id.to_string(), "name": name, "owner": owner, "key": key,
        "rights": {"read": rights.contains('r'), "write": rights.contains('w'), "execute": rights.contains('x')},
        "url": format!("{site_url}/wiki/{page_id}?shareKey={key}")})
}

async fn update_share(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Path((page_id, share_id)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Response> {
    require_signed_in(&user)?;
    can_share_page(&state, &user, &page_id).await?;
    let id: i64 = share_id
        .parse()
        .map_err(|_| StatusCode::NOT_FOUND.into_response())?;
    let row = sqlx::query("SELECT shares.owner_id, shares.name, shares.rights, shares.share_key FROM wiki_shares shares JOIN wiki_page_shares links ON links.share_id=shares.id WHERE links.page_id=$1 AND shares.id=$2")
        .bind(&page_id).bind(id).fetch_optional(&state.pool).await.map_err(|_| unavailable())?.ok_or_else(|| StatusCode::NOT_FOUND.into_response())?;
    let owner: Option<String> = row.try_get("owner_id").map_err(|_| unavailable())?;
    if owner.as_deref() != Some(user.id.as_str()) {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "You do not own this share",
        ));
    }
    let old_name: String = row.try_get("name").map_err(|_| unavailable())?;
    let old_rights: String = row.try_get("rights").map_err(|_| unavailable())?;
    let key: String = row.try_get("share_key").map_err(|_| unavailable())?;
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or(&old_name);
    if name.len() > 255 {
        return Err(api_error(StatusCode::BAD_REQUEST, "Share name is too long"));
    }
    let mut rights = body
        .get("rights")
        .and_then(Value::as_str)
        .map(normalize_rights)
        .unwrap_or(old_rights);
    for (field, right) in [("read", 'r'), ("write", 'w'), ("execute", 'x')] {
        if let Some(value) = body.get(field) {
            let Some(allowed) = value.as_bool() else {
                return Err(api_error(
                    StatusCode::BAD_REQUEST,
                    "Share right must be a boolean",
                ));
            };
            if allowed && !rights.contains(right) {
                rights.push(right);
            }
            if !allowed {
                rights.retain(|candidate| candidate != right);
            }
        }
    }
    sqlx::query("UPDATE wiki_shares SET name=$2, rights=$3, updated_at=now() WHERE id=$1")
        .bind(id)
        .bind(name)
        .bind(&rights)
        .execute(&state.pool)
        .await
        .map_err(|_| unavailable())?;
    Ok(Json(share_json(
        id,
        name,
        &user.id,
        &key,
        &rights,
        &state.public_urls.site_url,
        &page_id,
    )))
}

async fn delete_share(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Path((page_id, share_id)): Path<(String, String)>,
) -> Result<Json<Value>, Response> {
    require_signed_in(&user)?;
    can_share_page(&state, &user, &page_id).await?;
    let id: i64 = share_id
        .parse()
        .map_err(|_| StatusCode::NOT_FOUND.into_response())?;
    let owner: Option<String> = sqlx::query_scalar("SELECT owner_id FROM wiki_shares shares JOIN wiki_page_shares links ON links.share_id=shares.id WHERE links.page_id=$1 AND shares.id=$2")
        .bind(&page_id).bind(id).fetch_optional(&state.pool).await.map_err(|_| unavailable())?.flatten();
    if owner.as_deref() != Some(user.id.as_str()) {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "You do not own this share",
        ));
    }
    sqlx::query("DELETE FROM wiki_shares WHERE id=$1")
        .bind(id)
        .execute(&state.pool)
        .await
        .map_err(|_| unavailable())?;
    Ok(Json(json!({"success": true})))
}

pub(super) async fn can_access_page(
    pool: &sqlx::PgPool,
    page_id: &str,
    user: &AuthenticatedUser,
    right: &str,
    share_key: Option<&str>,
) -> Result<bool, sqlx::Error> {
    let Some(acl) = load_page_acl(pool, page_id).await? else {
        return Ok(false);
    };
    if is_admin(user) || acl.has_access(user, right, &[], &[]) {
        return Ok(true);
    }
    let Some(key) = share_key.filter(|key| !key.is_empty()) else {
        return Ok(false);
    };
    let Some(row) = sqlx::query(
        "SELECT shares.owner_id, shares.rights FROM wiki_shares shares \
         JOIN wiki_page_shares links ON links.share_id = shares.id \
         WHERE links.page_id = $1 AND shares.share_key = $2",
    )
    .bind(page_id)
    .bind(key)
    .fetch_optional(pool)
    .await?
    else {
        return Ok(false);
    };
    let Some(owner_id) = row.try_get::<Option<String>, _>("owner_id")? else {
        return Ok(false);
    };
    let rights: String = row.try_get("rights")?;
    let share_has_right =
        rights.contains(right) || (right == "r" && (rights.contains('w') || rights.contains('x')));
    if !share_has_right {
        return Ok(false);
    }
    let Some(owner) = sqlx::query(
        "SELECT users.roles, COALESCE(array_agg(DISTINCT role_permissions.permission_id) \
         FILTER (WHERE role_permissions.permission_id IS NOT NULL), ARRAY[]::text[]) AS permissions \
         FROM users LEFT JOIN LATERAL jsonb_array_elements_text(users.roles) AS user_roles(role_id) ON TRUE \
         LEFT JOIN role_permissions ON role_permissions.role_id = user_roles.role_id \
         WHERE users.id = $1 GROUP BY users.id, users.roles",
    )
    .bind(&owner_id)
    .fetch_optional(pool)
    .await?
    else {
        return Ok(false);
    };
    let roles: sqlx::types::Json<Vec<String>> = owner.try_get("roles")?;
    let owner = AuthenticatedUser {
        id: owner_id,
        roles: roles.0,
        permissions: owner.try_get("permissions")?,
    };
    Ok(crate::acl::share_grants_access(
        &acl, &owner, right, &rights,
    ))
}

pub(super) async fn apply_acl_string(
    transaction: &mut Transaction<'_, Postgres>,
    page_id: &str,
    owner_id: &str,
    source: &str,
) -> Result<(), sqlx::Error> {
    let acl = parse_legacy_object_acl(Some(owner_id), Some(source), DEFAULT_ACL)
        .map_err(|_| sqlx::Error::Protocol("Wiki ACL is invalid".to_owned()))?;
    replace_page_acl(transaction, page_id, &acl).await
}

pub(super) async fn apply_user_default(
    transaction: &mut Transaction<'_, Postgres>,
    page_id: &str,
    owner_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM wiki_page_acl_rules WHERE page_id = $1")
        .bind(page_id)
        .execute(&mut **transaction)
        .await?;
    let has_defaults: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM wiki_user_acl_defaults WHERE owner_id = $1)",
    )
    .bind(owner_id)
    .fetch_one(&mut **transaction)
    .await?;
    if has_defaults {
        sqlx::query(
            "INSERT INTO wiki_page_acl_rules (page_id, right_code, access_mode, role_id, permission_id) \
             SELECT $1, right_code, access_mode, role_id, permission_id FROM wiki_user_acl_defaults WHERE owner_id = $2",
        )
        .bind(page_id)
        .bind(owner_id)
        .execute(&mut **transaction)
        .await?;
        sqlx::query(
            "INSERT INTO wiki_page_acl_rule_users (rule_id, user_id) \
             SELECT page_rules.id, targets.user_id FROM wiki_user_acl_default_users targets \
             JOIN wiki_user_acl_defaults defaults ON defaults.id = targets.rule_id \
             JOIN wiki_page_acl_rules page_rules ON page_rules.page_id = $1 AND page_rules.right_code = defaults.right_code \
             WHERE defaults.owner_id = $2",
        )
        .bind(page_id)
        .bind(owner_id)
        .execute(&mut **transaction)
        .await?;
    } else {
        sqlx::query(
            "INSERT INTO wiki_page_acl_rules (page_id, right_code, access_mode) VALUES ($1, 'r', 'shared'), ($1, 'w', 'shared')",
        )
        .bind(page_id)
        .execute(&mut **transaction)
        .await?;
    }
    sqlx::query(
        "UPDATE wiki_pages SET \
         read_access = COALESCE((SELECT access_mode FROM wiki_page_acl_rules WHERE page_id = $1 AND right_code = 'r'), 'private'), \
         write_access = COALESCE((SELECT access_mode FROM wiki_page_acl_rules WHERE page_id = $1 AND right_code = 'w'), 'private') \
         WHERE id = $1",
    )
    .bind(page_id)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}
