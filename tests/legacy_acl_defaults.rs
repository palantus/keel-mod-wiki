use std::{
    env,
    time::{SystemTime, UNIX_EPOCH},
};

use keel_core::{
    AccessMode, LegacyAclDefaultSnapshot, ModuleDefinition, ObjectAclRule,
    run_migrations_with_modules,
};
use keel_mod_files::module_definition as files_module_definition;
use keel_mod_wiki::{
    LegacyWikiAclDefaultImportError, import_legacy_wiki_acl_defaults, module_definition,
};
use sqlx::{AssertSqlSafe, PgPool, postgres::PgPoolOptions};

async fn isolated_pool() -> (PgPool, PgPool, String) {
    let url = env::var("TEST_DATABASE_URL").expect("TEST_DATABASE_URL must be set");
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .expect("test database must be available");
    let suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is after the Unix epoch")
        .as_nanos();
    let schema = format!("wiki_acl_defaults_{}_{}", std::process::id(), suffix);
    sqlx::query(AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .expect("test schema must be created");
    let search_path = schema.clone();
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .after_connect(move |connection, _| {
            let search_path = search_path.clone();
            Box::pin(async move {
                sqlx::query("SELECT set_config('search_path', $1, false)")
                    .bind(search_path)
                    .execute(connection)
                    .await?;
                Ok(())
            })
        })
        .connect(&url)
        .await
        .expect("isolated test pool must connect");
    let modules: Vec<ModuleDefinition> = vec![files_module_definition(), module_definition()];
    run_migrations_with_modules(&pool, &modules, &["files".to_owned(), "wiki".to_owned()])
        .await
        .expect("Core, Files, and Wiki migrations must run");
    (pool, admin, schema)
}

async fn remove_schema(pool: PgPool, admin: PgPool, schema: &str) {
    pool.close().await;
    sqlx::query(AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&admin)
        .await
        .expect("test schema must be removed");
    admin.close().await;
}

fn rule(right: &str, mode: AccessMode, user_ids: Vec<String>) -> ObjectAclRule {
    ObjectAclRule {
        right: right.to_owned(),
        mode,
        role_id: None,
        permission_id: None,
        user_ids,
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set TEST_DATABASE_URL and run with --ignored"]
async fn wiki_acl_defaults_import_exactly_and_reject_changed_reruns() {
    let (pool, admin, schema) = isolated_pool().await;
    let owner_id = format!("synthetic-wiki-acl-owner-{schema}");
    let target_user_id = format!("synthetic-wiki-acl-target-{schema}");
    let empty_owner_id = format!("synthetic-wiki-acl-empty-owner-{schema}");
    for user_id in [&owner_id, &target_user_id, &empty_owner_id] {
        sqlx::query("INSERT INTO users (id, name) VALUES ($1, $1)")
            .bind(user_id)
            .execute(&pool)
            .await
            .expect("insert ACL user");
    }
    let defaults = vec![
        LegacyAclDefaultSnapshot {
            storage_id: 8701,
            owner_id: owner_id.clone(),
            data_type_id: "wiki".to_owned(),
            rules: Some(vec![
                rule("r", AccessMode::Private, Vec::new()),
                rule("w", AccessMode::Users, vec![target_user_id.clone()]),
            ]),
        },
        LegacyAclDefaultSnapshot {
            storage_id: 8702,
            owner_id: empty_owner_id.clone(),
            data_type_id: "wiki".to_owned(),
            rules: None,
        },
    ];

    let first = import_legacy_wiki_acl_defaults(&pool, &defaults)
        .await
        .expect("import Wiki ACL defaults");
    assert_eq!(first.defaults_inserted, 1);
    assert_eq!(first.defaults_unchanged, 1);
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT right_code, access_mode FROM wiki_user_acl_defaults \
         WHERE owner_id = $1 ORDER BY right_code",
    )
    .bind(&owner_id)
    .fetch_all(&pool)
    .await
    .expect("read back Wiki ACL defaults");
    assert_eq!(
        rows,
        vec![
            ("r".to_owned(), "private".to_owned()),
            ("w".to_owned(), "users".to_owned()),
        ]
    );
    let empty_owner_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM wiki_user_acl_defaults WHERE owner_id = $1")
            .bind(&empty_owner_id)
            .fetch_one(&pool)
            .await
            .expect("read back empty ACL default fallback");
    assert_eq!(empty_owner_count, 0);
    let stored_target: String = sqlx::query_scalar(
        "SELECT target.user_id FROM wiki_user_acl_defaults AS rule \
         JOIN wiki_user_acl_default_users AS target ON target.rule_id = rule.id \
         WHERE rule.owner_id = $1 AND rule.right_code = 'w'",
    )
    .bind(&owner_id)
    .fetch_one(&pool)
    .await
    .expect("read back Wiki ACL user target");
    assert_eq!(stored_target, target_user_id);

    let second = import_legacy_wiki_acl_defaults(&pool, &defaults)
        .await
        .expect("exact Wiki ACL rerun");
    assert_eq!(second.defaults_inserted, 0);
    assert_eq!(second.defaults_unchanged, 2);
    let mut conflicting = defaults;
    conflicting[0].rules = Some(vec![rule("r", AccessMode::Public, Vec::new())]);
    assert!(matches!(
        import_legacy_wiki_acl_defaults(&pool, &conflicting).await,
        Err(LegacyWikiAclDefaultImportError::Conflict)
    ));
    let preserved: Vec<(String, String)> = sqlx::query_as(
        "SELECT right_code, access_mode FROM wiki_user_acl_defaults \
         WHERE owner_id = $1 ORDER BY right_code",
    )
    .bind(&owner_id)
    .fetch_all(&pool)
    .await
    .expect("read preserved Wiki ACL defaults");
    assert_eq!(preserved, rows);

    remove_schema(pool, admin, &schema).await;
}
