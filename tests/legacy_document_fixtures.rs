use std::{
    env,
    time::{SystemTime, UNIX_EPOCH},
};

use keel_core::{
    extract_legacy_core_snapshots_with_remotes_for_import,
    import_legacy_core_snapshots_with_remotes, read_legacy_entity_storage_directory,
    run_migrations_with_modules,
};
use keel_mod_wiki::{
    LegacyWikiSetupNoopReport, extract_legacy_wiki_pages, import_legacy_wiki_pages,
    inspect_legacy_wiki_setup_noops, module_definition, validate_legacy_wiki_pages,
};
use sqlx::{AssertSqlSafe, PgPool, postgres::PgPoolOptions};

const IMPORT_SECRET: &str = "synthetic-test-secret-over-32-bytes";
const MAX_RECORD_LENGTH: usize = 8 * 1024 * 1024;

async fn isolated_pool() -> (PgPool, PgPool, String) {
    let url = env::var("TEST_DATABASE_URL").expect("TEST_DATABASE_URL must be set");
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let schema = format!("wiki_import_{}_{}", std::process::id(), timestamp);
    sqlx::query(AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .unwrap();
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
        .unwrap();
    (pool, admin, schema)
}

async fn remove_schema(pool: PgPool, admin: PgPool, schema: &str) {
    pool.close().await;
    sqlx::query(AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and KEEL_TEST_ENTITY_STORAGE_S1/S2"]
async fn imports_simple_wiki_pages_from_both_supplied_entity_storage_copies() {
    let modules = [module_definition()];
    for (name, variable, expected_documents) in [
        ("s1", "KEEL_TEST_ENTITY_STORAGE_S1", 4_usize),
        ("s2", "KEEL_TEST_ENTITY_STORAGE_S2", 4_usize),
    ] {
        let source = env::var(variable).unwrap_or_else(|_| panic!("{variable} must be set"));
        let (storage, source_report) =
            read_legacy_entity_storage_directory(&source, MAX_RECORD_LENGTH)
                .unwrap_or_else(|error| panic!("{name} storage read failed: {error}"));
        assert!(!source_report.files.is_empty(), "{name} files were read");
        let (core, api_keys, remotes) =
            extract_legacy_core_snapshots_with_remotes_for_import(&storage, IMPORT_SECRET)
                .unwrap_or_else(|error| panic!("{name} Core extraction failed: {error}"));
        let documents = extract_legacy_wiki_pages(&storage)
            .unwrap_or_else(|error| panic!("{name} Wiki extraction failed: {error}"));
        let setup_noops = inspect_legacy_wiki_setup_noops(&storage)
            .unwrap_or_else(|error| panic!("{name} Wiki setup inspection failed: {error}"));
        assert_eq!(
            setup_noops,
            LegacyWikiSetupNoopReport {
                global_setup_records: 1,
                user_setup_records: 0,
            },
            "{name} response-equivalent setup no-ops"
        );
        assert_eq!(documents.len(), expected_documents, "{name} document count");
        validate_legacy_wiki_pages(&documents)
            .unwrap_or_else(|error| panic!("{name} Wiki validation failed: {error}"));
        drop(storage);

        let (pool, admin, schema) = isolated_pool().await;
        run_migrations_with_modules(&pool, &modules, &["wiki".to_owned()])
            .await
            .unwrap_or_else(|error| panic!("{name} migrations failed: {error}"));
        import_legacy_core_snapshots_with_remotes(&pool, &core, &api_keys, &remotes, IMPORT_SECRET)
            .await
            .unwrap_or_else(|error| panic!("{name} Core import failed: {error}"));

        let first = import_legacy_wiki_pages(&pool, &documents)
            .await
            .unwrap_or_else(|error| panic!("{name} Wiki import failed: {error}"));
        assert_eq!(first.inserted, expected_documents, "{name} inserted count");
        assert_eq!(first.unchanged, 0, "{name} unchanged count");
        let second = import_legacy_wiki_pages(&pool, &documents)
            .await
            .unwrap_or_else(|error| panic!("{name} Wiki rerun failed: {error}"));
        assert_eq!(second.inserted, 0, "{name} rerun inserted count");
        assert_eq!(second.unchanged, expected_documents, "{name} rerun count");

        let page_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM wiki_pages")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(
            page_count, expected_documents as i64,
            "{name} stored page count"
        );
        let shared_pages: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM wiki_pages WHERE read_access = 'shared' AND write_access = 'shared'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(shared_pages, 1, "{name} shared page access preservation");
        let private_pages: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM wiki_pages WHERE read_access = 'private' AND write_access = 'private'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(private_pages, 3, "{name} private page access preservation");
        remove_schema(pool, admin, &schema).await;
    }
}
