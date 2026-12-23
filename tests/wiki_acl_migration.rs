use std::time::{SystemTime, UNIX_EPOCH};

use sqlx::{PgPool, postgres::PgPoolOptions};

async fn setup_private_schema(pool: &PgPool, schema: &str) {
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(pool)
        .await
        .expect("create isolated schema");
    sqlx::query(sqlx::AssertSqlSafe(format!("SET search_path TO {schema}")))
        .execute(pool)
        .await
        .expect("set isolated search path");
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set TEST_DATABASE_URL and run with --ignored"]
async fn normalized_acl_migration_preserves_page_and_revision_modes_exactly() {
    let url = std::env::var("TEST_DATABASE_URL").expect("TEST_DATABASE_URL must be set");
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .expect("disposable PostgreSQL must be reachable");
    let suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is valid")
        .as_nanos();
    let schema = format!("wiki_acl_migration_{suffix}");
    setup_private_schema(&admin, &schema).await;
    let result = async {
        sqlx::raw_sql("CREATE TABLE users(id TEXT PRIMARY KEY, name TEXT NOT NULL DEFAULT '', roles JSONB NOT NULL DEFAULT '[]'); CREATE TABLE roles(id TEXT PRIMARY KEY); CREATE TABLE permissions(id TEXT PRIMARY KEY); CREATE TABLE role_permissions(role_id TEXT REFERENCES roles(id), permission_id TEXT REFERENCES permissions(id), PRIMARY KEY(role_id, permission_id)); CREATE TABLE files(file_ref TEXT PRIMARY KEY);")
            .execute(&admin).await.expect("synthetic Core tables");
        sqlx::raw_sql(include_str!("../migrations/0001_wiki.sql"))
            .execute(&admin).await.expect("Wiki base migration");
        sqlx::raw_sql(include_str!("../migrations/0002_page_files.sql"))
            .execute(&admin).await.expect("Wiki files migration");
        sqlx::query("INSERT INTO users(id) VALUES ('owner-a'), ('owner-b')")
            .execute(&admin).await.expect("synthetic users");
        sqlx::query("INSERT INTO wiki_pages(id, owner_id, read_access, write_access) VALUES ('page-a', 'owner-a', 'public', 'private'), ('page-b', 'owner-b', 'shared', 'public')")
            .execute(&admin).await.expect("synthetic pages");
        sqlx::query("INSERT INTO wiki_revisions(page_id, title, body, read_access, write_access) VALUES ('page-a', 'rev-a', '', 'private', 'public'), ('page-b', 'rev-b', '', 'shared', 'private')")
            .execute(&admin).await.expect("synthetic revisions");
        sqlx::raw_sql(include_str!("../migrations/0003_normalized_acl.sql"))
            .execute(&admin).await.expect("normalized ACL migration");
        sqlx::raw_sql(include_str!("../migrations/0004_full_acl_modes.sql"))
            .execute(&admin).await.expect("full ACL mode migration");
        let page_rules: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT page_id, right_code, access_mode FROM wiki_page_acl_rules WHERE right_code <> 'x' ORDER BY page_id, right_code",
        ).fetch_all(&admin).await.expect("read back page ACL modes");
        assert_eq!(page_rules, vec![
            ("page-a".to_owned(), "r".to_owned(), "public".to_owned()),
            ("page-a".to_owned(), "w".to_owned(), "private".to_owned()),
            ("page-b".to_owned(), "r".to_owned(), "shared".to_owned()),
            ("page-b".to_owned(), "w".to_owned(), "public".to_owned()),
        ]);
        let revision_rules: Vec<(i64, String, String)> = sqlx::query_as(
            "SELECT revision_id, right_code, access_mode FROM wiki_revision_acl_rules ORDER BY revision_id, right_code",
        ).fetch_all(&admin).await.expect("read back revision ACL modes");
        assert_eq!(revision_rules.len(), 4);
        assert_eq!(revision_rules.iter().filter(|(_, right, _)| right == "x").count(), 0);
        assert_eq!(revision_rules.iter().map(|(_, right, mode)| (right.as_str(), mode.as_str())).collect::<Vec<_>>(), vec![("r", "private"), ("w", "public"), ("r", "shared"), ("w", "private")]);
        let execute_rules: i64 = sqlx::query_scalar("SELECT count(*) FROM wiki_page_acl_rules WHERE right_code = 'x'")
            .fetch_one(&admin).await.expect("execute rights are absent");
        assert_eq!(execute_rules, 0);
        sqlx::raw_sql(
            "INSERT INTO wiki_page_acl_rules (page_id, right_code, access_mode) VALUES ('page-a', 'x', 'role'), ('page-b', 'x', 'permission'); INSERT INTO wiki_user_acl_defaults (owner_id, right_code, access_mode) VALUES ('owner-a', 'x', 'role'), ('owner-b', 'x', 'permission');",
        )
        .execute(&admin)
        .await
        .expect("targetless legacy role and permission rules remain valid");
        sqlx::query("DELETE FROM wiki_page_acl_rules")
            .execute(&admin)
            .await
            .expect("clear targetless rows before target-shape checks");
        sqlx::raw_sql("INSERT INTO roles(id) VALUES ('role-a'); INSERT INTO permissions(id) VALUES ('permission-a');")
            .execute(&admin).await.expect("synthetic ACL targets");
        sqlx::query(
            "INSERT INTO wiki_page_acl_rules (page_id, right_code, access_mode, role_id) \
             VALUES ('page-a', 'r', 'role', 'role-a')",
        )
        .execute(&admin)
        .await
        .expect("role ACL with matching target is valid");
        sqlx::query(
            "INSERT INTO wiki_page_acl_rules (page_id, right_code, access_mode, permission_id) \
             VALUES ('page-b', 'r', 'permission', 'permission-a')",
        )
        .execute(&admin)
        .await
        .expect("permission ACL with matching target is valid");
        for (page_id, access_mode, role_id, permission_id) in [
            ("page-a", "role", None, Some("permission-a")),
            ("page-b", "permission", Some("role-a"), None),
            ("page-a", "private", Some("role-a"), None),
        ] {
            let invalid_shape = sqlx::query(
                "INSERT INTO wiki_page_acl_rules \
                 (page_id, right_code, access_mode, role_id, permission_id) \
                 VALUES ($1, 'x', $2, $3, $4)",
            )
            .bind(page_id)
            .bind(access_mode)
            .bind(role_id)
            .bind(permission_id)
            .execute(&admin)
            .await;
            assert!(invalid_shape.is_err(), "malformed ACL target shape was accepted");
        }
        sqlx::query("UPDATE wiki_pages SET read_access = 'role' WHERE id = 'page-a'")
            .execute(&admin).await.expect("page columns accept full ACL modes");
        sqlx::query("UPDATE wiki_revisions SET write_access = 'permission' WHERE page_id = 'page-a'")
            .execute(&admin).await.expect("revision columns accept full ACL modes");
    }.await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&admin)
        .await
        .expect("drop isolated schema");
    result
}
