use std::{
    collections::BTreeSet,
    env, fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

use bson::Bson;
use keel_core::{
    extract_legacy_core_snapshots_with_remotes_for_import,
    import_legacy_core_snapshots_with_remotes, read_legacy_entity_storage_directory,
    run_migrations_with_modules,
};
use keel_mod_wiki::{
    LegacyWikiSetupNoopReport, extract_legacy_wiki_images, extract_legacy_wiki_pages,
    import_legacy_wiki_image_files, import_legacy_wiki_pages_with_images,
    inspect_legacy_wiki_setup_noops, module_definition, validate_legacy_wiki_pages_with_images,
};
use sqlx::{AssertSqlSafe, PgPool, postgres::PgPoolOptions};

const IMPORT_SECRET: &str = "synthetic-test-secret-over-32-bytes";
const MAX_RECORD_LENGTH: usize = 8 * 1024 * 1024;

fn legacy_image_hashes(body: &str) -> BTreeSet<String> {
    let mut hashes = BTreeSet::new();
    let mut search_from = 0;
    while let Some(marker) = body[search_from..].find("](") {
        let url_start = search_from + marker + 2;
        let url_end = body[url_start..]
            .find([')', ' ', '\t', '\r', '\n'])
            .map(|offset| url_start + offset)
            .unwrap_or(body.len());
        let url = &body[url_start..url_end];
        if let Some(path) = url.strip_prefix("/img/") {
            let hash_len = path.bytes().take_while(u8::is_ascii_alphanumeric).count();
            let suffix = &path[hash_len..];
            if hash_len > 0 && (suffix.is_empty() || suffix.starts_with(['?', '#'])) {
                hashes.insert(path[..hash_len].to_owned());
            }
        }
        search_from = url_end.saturating_add(1).min(body.len());
    }
    hashes
}

struct TestBlobDirectory(PathBuf);

impl TestBlobDirectory {
    fn new(name: &str) -> Self {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let temporary_root = env::var_os("TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(env::temp_dir);
        let directory = temporary_root.join(format!(
            "keel-wiki-{name}-{}-{timestamp}",
            std::process::id()
        ));
        fs::create_dir_all(&directory).unwrap();
        Self(directory)
    }
}

impl Drop for TestBlobDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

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
    let modules = [keel_mod_files::module_definition(), module_definition()];
    for (name, variable, expected_documents, expected_revisions, expected_images) in [
        (
            "s1",
            "KEEL_TEST_ENTITY_STORAGE_S1",
            5_usize,
            2_usize,
            1_usize,
        ),
        (
            "s2",
            "KEEL_TEST_ENTITY_STORAGE_S2",
            4_usize,
            0_usize,
            0_usize,
        ),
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
        let images = extract_legacy_wiki_images(&storage, &documents)
            .unwrap_or_else(|error| panic!("{name} Wiki image extraction failed: {error}"));
        let setup_noops = inspect_legacy_wiki_setup_noops(&storage)
            .unwrap_or_else(|error| panic!("{name} Wiki setup inspection failed: {error}"));
        assert_eq!(
            setup_noops,
            LegacyWikiSetupNoopReport {
                global_setup_records: 1,
                user_setup_records: 0,
                ignored_enable_public_pages_properties: 0,
                ignored_access_properties: 0,
            },
            "{name} response-equivalent setup no-ops"
        );
        assert_eq!(documents.len(), expected_documents, "{name} document count");
        assert_eq!(images.len(), expected_images, "{name} image count");
        drop(storage);

        let (pool, admin, schema) = isolated_pool().await;
        run_migrations_with_modules(&pool, &modules, &["files".to_owned(), "wiki".to_owned()])
            .await
            .unwrap_or_else(|error| panic!("{name} migrations failed: {error}"));
        import_legacy_core_snapshots_with_remotes(&pool, &core, &api_keys, &remotes, IMPORT_SECRET)
            .await
            .unwrap_or_else(|error| panic!("{name} Core import failed: {error}"));

        let blob_directory = TestBlobDirectory::new(name);
        let image_import = import_legacy_wiki_image_files(
            &pool,
            &format!("fixture-{name}"),
            &source,
            &blob_directory.0,
            &images,
        )
        .await
        .unwrap_or_else(|error| panic!("{name} Wiki image file import failed: {error}"));
        assert_eq!(image_import.files_inserted, expected_images);
        assert_eq!(image_import.files_unchanged, 0);
        assert_eq!(
            image_import.payload_bytes_verified,
            images
                .iter()
                .map(|image| image.size_bytes as u64)
                .sum::<u64>(),
            "{name} payload verification"
        );
        validate_legacy_wiki_pages_with_images(&documents, &image_import.file_refs)
            .unwrap_or_else(|error| panic!("{name} Wiki validation failed: {error}"));

        let expected_page_image_links = documents
            .iter()
            .map(|document| legacy_image_hashes(&document.body).len())
            .sum::<usize>();
        let expected_revision_image_links = documents
            .iter()
            .flat_map(|document| document.revisions.iter())
            .map(|revision| legacy_image_hashes(&revision.body).len())
            .sum::<usize>();
        let first =
            import_legacy_wiki_pages_with_images(&pool, &documents, &image_import.file_refs)
                .await
                .unwrap_or_else(|error| panic!("{name} Wiki import failed: {error}"));
        assert_eq!(first.inserted, expected_documents, "{name} inserted count");
        assert_eq!(first.unchanged, 0, "{name} unchanged count");
        assert_eq!(
            first.revisions_inserted, expected_revisions,
            "{name} inserted revision count"
        );
        assert_eq!(first.revisions_unchanged, 0, "{name} unchanged revisions");
        assert_eq!(first.image_links_inserted, expected_page_image_links);
        assert_eq!(first.image_links_unchanged, 0);
        assert_eq!(
            first.revision_image_links_inserted,
            expected_revision_image_links
        );
        assert_eq!(first.revision_image_links_unchanged, 0);
        let second_image_import = import_legacy_wiki_image_files(
            &pool,
            &format!("fixture-{name}"),
            &source,
            &blob_directory.0,
            &images,
        )
        .await
        .unwrap_or_else(|error| panic!("{name} Wiki image rerun failed: {error}"));
        assert_eq!(second_image_import.files_inserted, 0);
        assert_eq!(second_image_import.files_unchanged, expected_images);
        if expected_page_image_links > 0 {
            sqlx::query("DELETE FROM wiki_page_files")
                .execute(&pool)
                .await
                .expect("simulate missing page-image link rows");
        }
        let second =
            import_legacy_wiki_pages_with_images(&pool, &documents, &second_image_import.file_refs)
                .await
                .unwrap_or_else(|error| panic!("{name} Wiki rerun failed: {error}"));
        assert_eq!(second.inserted, 0, "{name} rerun inserted count");
        assert_eq!(second.unchanged, expected_documents, "{name} rerun count");
        assert_eq!(
            second.revisions_inserted, 0,
            "{name} rerun inserted revisions"
        );
        assert_eq!(
            second.revisions_unchanged, expected_revisions,
            "{name} rerun unchanged revisions"
        );
        assert_eq!(second.image_links_inserted, expected_page_image_links);
        assert_eq!(second.image_links_unchanged, 0);
        assert_eq!(second.revision_image_links_inserted, 0);
        assert_eq!(
            second.revision_image_links_unchanged,
            expected_revision_image_links
        );
        let third =
            import_legacy_wiki_pages_with_images(&pool, &documents, &second_image_import.file_refs)
                .await
                .unwrap_or_else(|error| panic!("{name} reconciled Wiki rerun failed: {error}"));
        assert_eq!(third.image_links_inserted, 0);
        assert_eq!(third.image_links_unchanged, expected_page_image_links);
        assert_eq!(third.revision_image_links_inserted, 0);
        assert_eq!(
            third.revision_image_links_unchanged,
            expected_revision_image_links
        );

        let page_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM wiki_pages")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(
            page_count, expected_documents as i64,
            "{name} stored page count"
        );
        let image_link_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM wiki_page_files")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(
            image_link_count, expected_page_image_links as i64,
            "{name} persisted page-image links"
        );
        let revision_image_link_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM wiki_revision_files")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(
            revision_image_link_count, expected_revision_image_links as i64,
            "{name} persisted revision-image links"
        );
        let legacy_page_image_urls: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM wiki_pages WHERE body LIKE '%/img/%'")
                .fetch_one(&pool)
                .await
                .unwrap();
        let legacy_revision_image_urls: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM wiki_revisions WHERE body LIKE '%/img/%'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(legacy_page_image_urls, 0, "{name} page image URL rewrite");
        assert_eq!(
            legacy_revision_image_urls, 0,
            "{name} revision image URL rewrite"
        );
        let persisted_page_acl = sqlx::query_as::<_, (String, String, String)>(
            "SELECT id, read_access, write_access FROM wiki_pages ORDER BY id",
        )
        .fetch_all(&pool)
        .await
        .unwrap()
        .into_iter()
        .collect::<BTreeSet<_>>();
        let extracted_page_acl = documents
            .iter()
            .map(|document| {
                (
                    document.id.clone(),
                    document.read_access.clone(),
                    document.write_access.clone(),
                )
            })
            .collect::<BTreeSet<_>>();
        assert_eq!(
            persisted_page_acl
                .symmetric_difference(&extracted_page_acl)
                .count(),
            0,
            "{name} per-page read/write ACLs match extracted source ACLs"
        );
        remove_schema(pool, admin, &schema).await;
    }
}

#[test]
#[ignore = "reads approved EntityStorage metadata only; does not print page content"]
fn reports_value_free_legacy_wiki_image_reference_inventory() {
    for (name, variable) in [
        ("s1", "KEEL_TEST_ENTITY_STORAGE_S1"),
        ("s2", "KEEL_TEST_ENTITY_STORAGE_S2"),
    ] {
        let source = env::var(variable).unwrap_or_else(|_| panic!("{variable} must be set"));
        let (snapshot, _) = read_legacy_entity_storage_directory(&source, MAX_RECORD_LENGTH)
            .unwrap_or_else(|_| panic!("{name} metadata snapshot could not be read"));
        let (_pages, extraction_status) = match extract_legacy_wiki_pages(&snapshot) {
            Ok(pages) => (pages, "ok"),
            Err(error) => {
                let field = error
                    .split_once(" invalid ")
                    .map(|(_, field)| field)
                    .unwrap_or_default();
                let safe_field = match field {
                    "history" => "history",
                    "properties" => "properties",
                    "tag" => "tag",
                    "relation" => "relation",
                    "id" => "id",
                    "acl" => "acl",
                    "modified" => "modified",
                    "created" => "created",
                    "title" => "title",
                    "body" => "body",
                    "owner" => "owner",
                    "author" => "author",
                    _ => "other",
                };
                (Vec::new(), safe_field)
            }
        };
        let wiki_ids = snapshot
            .tags
            .iter()
            .filter_map(|(id, tags)| tags.contains("wiki").then_some(*id))
            .collect::<BTreeSet<_>>();
        let revision_ids = snapshot
            .tags
            .iter()
            .filter_map(|(id, tags)| {
                (tags.contains("wiki") && tags.contains("revision")).then_some(*id)
            })
            .collect::<BTreeSet<_>>();
        let file_ids = snapshot
            .tags
            .iter()
            .filter_map(|(id, tags)| tags.contains("file").then_some(*id))
            .collect::<BTreeSet<_>>();
        let wiki_image_ids = snapshot
            .tags
            .iter()
            .filter_map(|(id, tags)| tags.contains("wiki-image").then_some(*id))
            .collect::<BTreeSet<_>>();
        let mut wiki_file_relations = 0_usize;
        let mut page_image_relations = 0_usize;
        let mut wiki_relation_kinds = std::collections::BTreeMap::new();
        for relation in &snapshot.relations {
            let touches_wiki =
                wiki_ids.contains(&relation.source_id) || wiki_ids.contains(&relation.target_id);
            if !touches_wiki {
                continue;
            }
            if (wiki_ids.contains(&relation.source_id) && file_ids.contains(&relation.target_id))
                || (file_ids.contains(&relation.source_id)
                    && wiki_ids.contains(&relation.target_id))
            {
                wiki_file_relations += 1;
            }
            if relation.relation == "image"
                && wiki_ids.contains(&relation.source_id)
                && wiki_image_ids.contains(&relation.target_id)
            {
                page_image_relations += 1;
            }
            let kind = match relation.relation.as_str() {
                "owner" | "author" | "file" | "image" | "attachment" | "revision" => {
                    relation.relation.as_str()
                }
                _ => "other",
            };
            *wiki_relation_kinds.entry(kind).or_insert(0_usize) += 1;
        }
        let mut references = 0_usize;
        let mut numeric_blob_matches = 0_usize;
        let mut numeric_file_matches = 0_usize;
        let mut opaque_reference_shapes = 0_usize;
        let mut legacy_image_references = 0_usize;
        let mut legacy_references_matching_images = 0_usize;
        let image_hashes = wiki_image_ids
            .iter()
            .filter_map(|id| {
                snapshot
                    .properties
                    .get(id)
                    .and_then(|properties| properties.get("hash"))
                    .and_then(Bson::as_str)
            })
            .collect::<BTreeSet<_>>();
        let image_share_keys_present = wiki_image_ids
            .iter()
            .filter(|id| {
                snapshot
                    .properties
                    .get(id)
                    .is_some_and(|properties| properties.contains_key("shareKey"))
            })
            .count();
        for body in snapshot.tags.iter().filter_map(|(id, tags)| {
            tags.contains("wiki")
                .then(|| snapshot.properties.get(id))
                .flatten()
                .and_then(|properties| properties.get("body"))
                .and_then(Bson::as_str)
        }) {
            for suffix in body.split("/img/").skip(1) {
                let token = suffix
                    .chars()
                    .take_while(|character| character.is_ascii_alphanumeric())
                    .collect::<String>();
                if token.is_empty() {
                    continue;
                }
                legacy_image_references += 1;
                legacy_references_matching_images +=
                    usize::from(image_hashes.contains(token.as_str()));
            }
            for suffix in body.split("/wiki/image/").skip(1) {
                let token = suffix
                    .split(|character: char| !character.is_ascii_alphanumeric())
                    .next()
                    .unwrap_or_default();
                if token.is_empty() {
                    continue;
                }
                references += 1;
                if token.len() == 32 && token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                    opaque_reference_shapes += 1;
                }
                if let Ok(storage_id) = token.parse::<u64>() {
                    numeric_blob_matches += usize::from(snapshot.blobs.contains(&storage_id));
                    numeric_file_matches += usize::from(file_ids.contains(&storage_id));
                }
            }
        }
        println!(
            "source={name} page_extraction={extraction_status} wiki_records={} revision_records={} current_page_records={} legacy_image_references={} legacy_refs_matching_wiki_images={} wiki_image_entities={} wiki_image_payloads={} image_share_keys_present={} page_image_relations={} image_references={} numeric_refs_matching_blob_index={} numeric_refs_matching_file_entities={} opaque_reference_shapes={} wiki_file_relations={} wiki_relation_kinds={wiki_relation_kinds:?}",
            wiki_ids.len(),
            revision_ids.len(),
            wiki_ids.len() - revision_ids.len(),
            legacy_image_references,
            legacy_references_matching_images,
            wiki_image_ids.len(),
            wiki_image_ids
                .iter()
                .filter(|id| snapshot.blobs.contains(id))
                .count(),
            image_share_keys_present,
            page_image_relations,
            references,
            numeric_blob_matches,
            numeric_file_matches,
            opaque_reference_shapes,
            wiki_file_relations,
        );
    }
}
