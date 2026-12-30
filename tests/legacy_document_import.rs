use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use bson::Bson;
use keel_core::{
    LegacyEntityStorageRelation, LegacyEntityStorageSnapshot, run_migrations_with_modules,
};
use keel_mod_files::FilesProvider;
use keel_mod_wiki::{
    LegacyWikiDocumentImportError, extract_legacy_wiki_pages, import_legacy_wiki_pages,
    import_legacy_wiki_pages_with_images, module_definition,
};
use sqlx::{Row, postgres::PgPoolOptions};

type StoredAclRule = (String, String, Option<String>, Option<String>, Vec<String>);

fn synthetic_snapshot(
    page_id: &str,
    owner_id: &str,
    author_id: &str,
) -> LegacyEntityStorageSnapshot {
    let mut snapshot = LegacyEntityStorageSnapshot::default();
    snapshot.tags.insert(
        1,
        BTreeSet::from([
            "wiki".to_owned(),
            "user-doc".to_owned(),
            "user-guide".to_owned(),
        ]),
    );
    snapshot.properties.insert(
        1,
        BTreeMap::from([
            (
                "acl".to_owned(),
                Bson::String("r:private;w:private".to_owned()),
            ),
            (
                "body".to_owned(),
                Bson::String("A **formatted** paragraph".to_owned()),
            ),
            (
                "created".to_owned(),
                Bson::String("2026-03-04T05:06:07.890".to_owned()),
            ),
            (
                "html".to_owned(),
                Bson::String("<p>derived legacy html</p>".to_owned()),
            ),
            ("id".to_owned(), Bson::String(page_id.to_owned())),
            (
                "modified".to_owned(),
                Bson::String("2026-03-05T06:07:08.901".to_owned()),
            ),
            ("title".to_owned(), Bson::String("Legacy doc".to_owned())),
        ]),
    );
    for (storage_id, id) in [(10, owner_id), (11, author_id)] {
        snapshot
            .tags
            .insert(storage_id, BTreeSet::from(["user".to_owned()]));
        snapshot.properties.insert(
            storage_id,
            BTreeMap::from([("id".to_owned(), Bson::String(id.to_owned()))]),
        );
    }
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 1,
        target_id: 10,
        relation: "owner".to_owned(),
    });
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 1,
        target_id: 11,
        relation: "author".to_owned(),
    });
    snapshot
}

fn add_revision(snapshot: &mut LegacyEntityStorageSnapshot, page_id: &str) {
    snapshot.tags.insert(
        12,
        BTreeSet::from(["wiki".to_owned(), "revision".to_owned()]),
    );
    snapshot.properties.insert(
        12,
        BTreeMap::from([
            (
                "acl".to_owned(),
                Bson::String("r:private;w:private".to_owned()),
            ),
            ("body".to_owned(), Bson::String("Earlier body".to_owned())),
            (
                "created".to_owned(),
                Bson::String("2024-01-01T00:00:00.000".to_owned()),
            ),
            ("id".to_owned(), Bson::String(page_id.to_owned())),
            (
                "modified".to_owned(),
                Bson::String("2024-01-02T00:00:00.000".to_owned()),
            ),
            ("title".to_owned(), Bson::String("Earlier title".to_owned())),
        ]),
    );
    for (source_id, target_id, relation) in
        [(1, 12, "revision"), (12, 10, "owner"), (12, 11, "author")]
    {
        snapshot.relations.insert(LegacyEntityStorageRelation {
            source_id,
            target_id,
            relation: relation.to_owned(),
        });
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set TEST_DATABASE_URL and run with --ignored"]
async fn imports_private_user_documents_idempotently_and_preserves_page_state() {
    let database_url = env::var("TEST_DATABASE_URL").expect("TEST_DATABASE_URL must be set");
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&database_url)
        .await
        .expect("test database must be available");
    let modules = [keel_mod_files::module_definition(), module_definition()];
    run_migrations_with_modules(&pool, &modules, &["files".to_owned(), "wiki".to_owned()])
        .await
        .expect("Core and Wiki migrations");

    let suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is after the Unix epoch")
        .as_nanos();
    let page_id = format!("legacy-doc-{suffix}");
    let owner_id = format!("legacy-owner-{suffix}");
    let author_id = format!("legacy-author-{suffix}");
    sqlx::query(
        "INSERT INTO users (id, name) VALUES ($1, $1), ($2, $2) \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(&owner_id)
    .bind(&author_id)
    .execute(&pool)
    .await
    .unwrap();

    let mut snapshot = synthetic_snapshot(&page_id, &owner_id, &author_id);
    add_revision(&mut snapshot, &page_id);
    let documents = extract_legacy_wiki_pages(&snapshot).unwrap();
    let first = import_legacy_wiki_pages(&pool, &documents).await.unwrap();
    assert_eq!((first.inserted, first.unchanged), (1, 0));
    assert_eq!(
        (first.revisions_inserted, first.revisions_unchanged),
        (1, 0)
    );
    let page_acl = sqlx::query_as::<_, (String, String)>(
        "SELECT right_code, access_mode FROM wiki_page_acl_rules \
         WHERE page_id = $1 ORDER BY right_code",
    )
    .bind(&page_id)
    .fetch_all(&pool)
    .await
    .expect("imported page ACL rules must be readable");
    assert_eq!(
        page_acl,
        [
            ("r".to_owned(), "private".to_owned()),
            ("w".to_owned(), "private".to_owned())
        ]
    );
    let revision_acl = sqlx::query_as::<_, (String, String)>(
        "SELECT rules.right_code, rules.access_mode \
         FROM wiki_revision_acl_rules AS rules \
         JOIN wiki_revisions AS revisions ON revisions.id = rules.revision_id \
         WHERE revisions.page_id = $1 ORDER BY rules.right_code",
    )
    .bind(&page_id)
    .fetch_all(&pool)
    .await
    .expect("imported revision ACL rules must be readable");
    assert_eq!(
        revision_acl,
        [
            ("r".to_owned(), "private".to_owned()),
            ("w".to_owned(), "private".to_owned())
        ]
    );
    let second = import_legacy_wiki_pages(&pool, &documents).await.unwrap();
    assert_eq!((second.inserted, second.unchanged), (0, 1));
    assert_eq!(
        (second.revisions_inserted, second.revisions_unchanged),
        (0, 1)
    );

    let stored_revision = sqlx::query("SELECT title, body FROM wiki_revisions WHERE page_id = $1")
        .bind(&page_id)
        .fetch_one(&pool)
        .await
        .expect("legacy revision must be imported");
    assert_eq!(
        stored_revision.try_get::<String, _>("title").unwrap(),
        "Earlier title"
    );
    assert_eq!(
        stored_revision.try_get::<String, _>("body").unwrap(),
        "Earlier body"
    );
    let stored_revision_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM wiki_revisions WHERE page_id = $1")
            .bind(&page_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        stored_revision_count, 1,
        "rerun must not duplicate revisions"
    );

    let row = sqlx::query(
        "SELECT title, body, tags, owner_id, author_id, read_access, write_access, \
         to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS') AS created, \
         to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS') AS modified \
         FROM wiki_pages WHERE id = $1",
    )
    .bind(&page_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row.try_get::<String, _>("title").unwrap(), "Legacy doc");
    assert_eq!(
        row.try_get::<String, _>("body").unwrap(),
        "A **formatted** paragraph"
    );
    assert_eq!(
        row.try_get::<Vec<String>, _>("tags").unwrap(),
        ["user-doc", "user-guide"]
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("owner_id")
            .unwrap()
            .as_deref(),
        Some(owner_id.as_str())
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("author_id")
            .unwrap()
            .as_deref(),
        Some(author_id.as_str())
    );
    assert_eq!(row.try_get::<String, _>("read_access").unwrap(), "private");
    assert_eq!(row.try_get::<String, _>("write_access").unwrap(), "private");
    assert_eq!(
        row.try_get::<String, _>("created").unwrap(),
        "2026-03-04T05:06:07.890"
    );
    assert_eq!(
        row.try_get::<String, _>("modified").unwrap(),
        "2026-03-05T06:07:08.901"
    );

    let new_page_id = format!("legacy-new-{suffix}");
    let conflict_page_id = format!("legacy-conflict-{suffix}");
    let new_snapshot = synthetic_snapshot(&new_page_id, &owner_id, &author_id);
    let new_document = extract_legacy_wiki_pages(&new_snapshot).unwrap().remove(0);
    let conflict_snapshot = synthetic_snapshot(&conflict_page_id, &owner_id, &author_id);
    let conflict_document = extract_legacy_wiki_pages(&conflict_snapshot)
        .unwrap()
        .remove(0);
    sqlx::query(
        "INSERT INTO wiki_pages \
         (id, title, body, tags, owner_id, author_id, read_access, write_access, created_at, updated_at) \
         VALUES ($1, 'Existing target page', 'Existing target body', ARRAY['user-doc', 'user-guide'], \
                 $2, $3, 'private', 'private', '2026-03-04T05:06:07.890Z', '2026-03-05T06:07:08.901Z')",
    )
    .bind(&conflict_page_id)
    .bind(&owner_id)
    .bind(&author_id)
    .execute(&pool)
    .await
    .unwrap();
    let conflict = import_legacy_wiki_pages(&pool, &[new_document, conflict_document]).await;
    assert!(matches!(
        conflict,
        Err(LegacyWikiDocumentImportError::Conflict { index: 2 })
    ));
    let new_page_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM wiki_pages WHERE id = $1)")
            .bind(&new_page_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!new_page_exists, "earlier batch insert must roll back");
    let existing_title: String = sqlx::query_scalar("SELECT title FROM wiki_pages WHERE id = $1")
        .bind(&conflict_page_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(existing_title, "Existing target page");

    let missing_owner_id = format!("legacy-missing-owner-{suffix}");
    let missing_owner_page_id = format!("legacy-missing-owner-doc-{suffix}");
    let missing_owner_snapshot =
        synthetic_snapshot(&missing_owner_page_id, &missing_owner_id, &author_id);
    let missing_owner_document = extract_legacy_wiki_pages(&missing_owner_snapshot)
        .unwrap()
        .remove(0);
    let missing_owner = import_legacy_wiki_pages(&pool, &[missing_owner_document]).await;
    assert!(matches!(
        missing_owner,
        Err(LegacyWikiDocumentImportError::MissingUsers { count: 1 })
    ));
    let missing_owner_page_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM wiki_pages WHERE id = $1)")
            .bind(&missing_owner_page_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(
        !missing_owner_page_exists,
        "missing users must fail before writes"
    );
    pool.close().await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set TEST_DATABASE_URL and run with --ignored"]
async fn imports_full_page_and_revision_acl_rules_and_rejects_acl_conflicts() {
    let database_url = env::var("TEST_DATABASE_URL").expect("TEST_DATABASE_URL must be set");
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&database_url)
        .await
        .expect("test database must be available");
    let modules = [keel_mod_files::module_definition(), module_definition()];
    run_migrations_with_modules(&pool, &modules, &["files".to_owned(), "wiki".to_owned()])
        .await
        .expect("Core and Wiki migrations");

    let suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is after the Unix epoch")
        .as_nanos();
    let page_id = format!("legacy-acl-page-{suffix}");
    let owner_id = format!("legacy-acl-owner-{suffix}");
    let author_id = format!("legacy-acl-author-{suffix}");
    let reader_id = format!("legacy-acl-reader-{suffix}");
    sqlx::query("INSERT INTO users (id, name) VALUES ($1, $1), ($2, $2), ($3, $3)")
        .bind(&owner_id)
        .bind(&author_id)
        .bind(&reader_id)
        .execute(&pool)
        .await
        .unwrap();

    let mut snapshot = synthetic_snapshot(&page_id, &owner_id, &author_id);
    snapshot.properties.get_mut(&1).unwrap().insert(
        "acl".to_owned(),
        Bson::String("r:role:wiki;w:permission:wiki.edit;x:public".to_owned()),
    );
    add_revision(&mut snapshot, &page_id);
    snapshot.properties.get_mut(&12).unwrap().insert(
        "acl".to_owned(),
        Bson::String(format!("r:users:{reader_id};w:permission:wiki.read")),
    );
    let documents = extract_legacy_wiki_pages(&snapshot).unwrap();

    let first = import_legacy_wiki_pages(&pool, &documents).await.unwrap();
    assert_eq!((first.inserted, first.revisions_inserted), (1, 1));
    let page_rules: Vec<StoredAclRule> = sqlx::query_as(
        "SELECT rules.right_code, rules.access_mode, rules.role_id, rules.permission_id, \
                    COALESCE(array_agg(targets.user_id ORDER BY targets.user_id) \
                        FILTER (WHERE targets.user_id IS NOT NULL), ARRAY[]::text[]) \
             FROM wiki_page_acl_rules AS rules \
             LEFT JOIN wiki_page_acl_rule_users AS targets ON targets.rule_id = rules.id \
             WHERE rules.page_id = $1 GROUP BY rules.id ORDER BY rules.right_code",
    )
    .bind(&page_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        page_rules,
        vec![
            (
                "r".to_owned(),
                "role".to_owned(),
                Some("wiki".to_owned()),
                None,
                vec![]
            ),
            (
                "w".to_owned(),
                "permission".to_owned(),
                None,
                Some("wiki.edit".to_owned()),
                vec![]
            ),
            ("x".to_owned(), "public".to_owned(), None, None, vec![]),
        ]
    );
    let revision_rules: Vec<StoredAclRule> = sqlx::query_as(
        "SELECT rules.right_code, rules.access_mode, rules.role_id, rules.permission_id, \
                    COALESCE(array_agg(targets.user_id ORDER BY targets.user_id) \
                        FILTER (WHERE targets.user_id IS NOT NULL), ARRAY[]::text[]) \
             FROM wiki_revision_acl_rules AS rules \
             JOIN wiki_revisions AS revisions ON revisions.id = rules.revision_id \
             LEFT JOIN wiki_revision_acl_rule_users AS targets ON targets.rule_id = rules.id \
             WHERE revisions.page_id = $1 GROUP BY rules.id ORDER BY rules.right_code",
    )
    .bind(&page_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        revision_rules,
        vec![
            (
                "r".to_owned(),
                "users".to_owned(),
                None,
                None,
                vec![reader_id]
            ),
            (
                "w".to_owned(),
                "permission".to_owned(),
                None,
                Some("wiki.read".to_owned()),
                vec![]
            ),
        ]
    );
    let second = import_legacy_wiki_pages(&pool, &documents).await.unwrap();
    assert_eq!((second.inserted, second.unchanged), (0, 1));

    sqlx::query(
        "UPDATE wiki_page_acl_rules SET access_mode = 'private', role_id = NULL \
         WHERE page_id = $1 AND right_code = 'r'",
    )
    .bind(&page_id)
    .execute(&pool)
    .await
    .unwrap();
    let conflict = import_legacy_wiki_pages(&pool, &documents).await;
    assert!(matches!(
        conflict,
        Err(LegacyWikiDocumentImportError::Conflict { index: 1 })
    ));
    pool.close().await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set TEST_DATABASE_URL and run with --ignored"]
async fn missing_user_check_is_atomic_with_document_insert() {
    let database_url = env::var("TEST_DATABASE_URL").expect("TEST_DATABASE_URL must be set");
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&database_url)
        .await
        .expect("test database must be available");
    let modules = [keel_mod_files::module_definition(), module_definition()];
    run_migrations_with_modules(&pool, &modules, &["files".to_owned(), "wiki".to_owned()])
        .await
        .expect("Core and Wiki migrations");

    let suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is after the Unix epoch")
        .as_nanos();
    let owner_id = format!("legacy-racing-owner-{suffix}");
    let author_id = format!("legacy-racing-author-{suffix}");
    let page_id = format!("legacy-racing-doc-{suffix}");
    sqlx::query("INSERT INTO users (id, name) VALUES ($1, $1), ($2, $2)")
        .bind(&owner_id)
        .bind(&author_id)
        .execute(&pool)
        .await
        .unwrap();

    let snapshot = synthetic_snapshot(&page_id, &owner_id, &author_id);
    let document = extract_legacy_wiki_pages(&snapshot).unwrap().remove(0);
    let application_name = format!("wiki_doc_race_{suffix}");
    let importer_pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&database_url)
        .await
        .expect("importer test connection must be available");
    sqlx::query_scalar::<_, String>("SELECT set_config('application_name', $1, false)")
        .bind(&application_name)
        .fetch_one(&importer_pool)
        .await
        .unwrap();

    let mut deletion = pool.begin().await.unwrap();
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(&owner_id)
        .execute(&mut *deletion)
        .await
        .unwrap();

    let import_task =
        tokio::spawn(async move { import_legacy_wiki_pages(&importer_pool, &[document]).await });
    let reached_lock_wait = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity \
                 WHERE application_name = $1 AND state = 'active' AND wait_event_type = 'Lock')",
            )
            .bind(&application_name)
            .fetch_one(&pool)
            .await
            .unwrap();
            if waiting {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    if reached_lock_wait.is_err() {
        deletion.rollback().await.unwrap();
        import_task.abort();
        panic!("document import did not wait on the concurrent user deletion");
    }

    deletion.commit().await.unwrap();
    let result = import_task.await.unwrap();
    assert!(matches!(
        result,
        Err(LegacyWikiDocumentImportError::MissingUsers { count: 1 })
    ));
    let page_exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM wiki_pages WHERE id = $1)")
            .bind(&page_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!page_exists, "missing user must prevent the page insert");
    pool.close().await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set TEST_DATABASE_URL and run with --ignored"]
async fn imports_revision_images_only_to_their_revision_relations() {
    let database_url = env::var("TEST_DATABASE_URL").expect("TEST_DATABASE_URL must be set");
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&database_url)
        .await
        .expect("test database must be available");
    let modules = [keel_mod_files::module_definition(), module_definition()];
    run_migrations_with_modules(&pool, &modules, &["files".to_owned(), "wiki".to_owned()])
        .await
        .expect("Core and Wiki migrations");

    let suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is after the Unix epoch")
        .as_nanos();
    let page_id = format!("legacy-revision-image-{suffix}");
    let owner_id = format!("legacy-revision-image-owner-{suffix}");
    let author_id = format!("legacy-revision-image-author-{suffix}");
    sqlx::query("INSERT INTO users (id, name) VALUES ($1, $1), ($2, $2)")
        .bind(&owner_id)
        .bind(&author_id)
        .execute(&pool)
        .await
        .expect("create imported page users");

    let legacy_hash = "legacyrevisionimage";
    let files = FilesProvider::with_pool(pool.clone());
    let file_ref = files
        .create_file_metadata(&owner_id, "revision.png", "image/png")
        .await
        .expect("create target Files metadata");
    let mut snapshot = synthetic_snapshot(&page_id, &owner_id, &author_id);
    add_revision(&mut snapshot, &page_id);
    let mut documents = extract_legacy_wiki_pages(&snapshot).expect("extract synthetic Wiki page");
    documents[0].revisions[0].body = format!("![historical](/img/{legacy_hash})");
    documents[0].linked_image_hashes = vec![legacy_hash.to_owned()];
    let image_refs = BTreeMap::from([(legacy_hash.to_owned(), file_ref.clone())]);

    let imported = import_legacy_wiki_pages_with_images(&pool, &documents, &image_refs)
        .await
        .expect("import revision and its image reference");
    assert_eq!(imported.image_links_inserted, 0);
    assert_eq!(imported.revision_image_links_inserted, 1);

    let page_link_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM wiki_page_files WHERE page_id = $1")
            .bind(&page_id)
            .fetch_one(&pool)
            .await
            .expect("read current-page image relations");
    let revision_link_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM wiki_revision_files AS image \
         JOIN wiki_revisions AS revision ON revision.id = image.revision_id \
         WHERE revision.page_id = $1 AND image.file_ref = $2",
    )
    .bind(&page_id)
    .bind(file_ref.as_str())
    .fetch_one(&pool)
    .await
    .expect("read revision image relations");
    assert_eq!(
        page_link_count, 0,
        "historical images are not current-page links"
    );
    assert_eq!(
        revision_link_count, 1,
        "historical image is linked to its revision"
    );

    let rerun = import_legacy_wiki_pages_with_images(&pool, &documents, &image_refs)
        .await
        .expect("exact rerun preserves revision image relation");
    assert_eq!(rerun.revision_image_links_inserted, 0);
    assert_eq!(rerun.revision_image_links_unchanged, 1);
    let rerun_link_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM wiki_revision_files AS image \
         JOIN wiki_revisions AS revision ON revision.id = image.revision_id \
         WHERE revision.page_id = $1 AND image.file_ref = $2",
    )
    .bind(&page_id)
    .bind(file_ref.as_str())
    .fetch_one(&pool)
    .await
    .expect("read revision image relations after rerun");
    assert_eq!(
        rerun_link_count, 1,
        "rerun does not duplicate image relations"
    );
    pool.close().await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set TEST_DATABASE_URL and run with --ignored"]
async fn revision_image_migration_backfills_existing_revision_bodies() {
    let database_url = env::var("TEST_DATABASE_URL").expect("TEST_DATABASE_URL must be set");
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&database_url)
        .await
        .expect("test database must be available");
    let modules = [keel_mod_files::module_definition(), module_definition()];
    run_migrations_with_modules(&pool, &modules, &["files".to_owned(), "wiki".to_owned()])
        .await
        .expect("Core and Wiki migrations");

    let suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is after the Unix epoch")
        .as_nanos();
    let page_id = format!("revision-image-migration-{suffix}");
    let owner_id = format!("revision-image-migration-owner-{suffix}");
    let author_id = format!("revision-image-migration-author-{suffix}");
    sqlx::query("INSERT INTO users (id, name) VALUES ($1, $1), ($2, $2)")
        .bind(&owner_id)
        .bind(&author_id)
        .execute(&pool)
        .await
        .expect("create revision users");
    let file_ref = FilesProvider::with_pool(pool.clone())
        .create_file_metadata(&owner_id, "revision.png", "image/png")
        .await
        .expect("create referenced Files metadata");
    sqlx::query("INSERT INTO wiki_pages (id, owner_id, author_id) VALUES ($1, $2, $3)")
        .bind(&page_id)
        .bind(&owner_id)
        .bind(&author_id)
        .execute(&pool)
        .await
        .expect("create page");
    sqlx::query(
        "INSERT INTO wiki_revisions (page_id, title, body, read_access, write_access, author_id) \
         VALUES ($1, 'Historical image', $2, 'private', 'private', $3)",
    )
    .bind(&page_id)
    .bind(format!("![historical](/img/{})", file_ref.as_str()))
    .bind(&author_id)
    .execute(&pool)
    .await
    .expect("create pre-migration revision body");

    sqlx::query("DROP TABLE wiki_revision_files")
        .execute(&pool)
        .await
        .expect("restore pre-migration revision schema");
    sqlx::raw_sql(include_str!("../migrations/0005_revision_files.sql"))
        .execute(&pool)
        .await
        .expect("apply revision-image migration and backfill");

    let backfilled: bool = sqlx::query_scalar(
        "SELECT EXISTS( \
            SELECT 1 FROM wiki_revision_files AS image \
            JOIN wiki_revisions AS revision ON revision.id = image.revision_id \
            WHERE revision.page_id = $1 AND image.file_ref = $2 \
        )",
    )
    .bind(&page_id)
    .bind(file_ref.as_str())
    .fetch_one(&pool)
    .await
    .expect("read backfilled revision relation");
    assert!(
        backfilled,
        "migration preserves image references in old revisions"
    );
    pool.close().await;
}
