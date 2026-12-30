use std::{env, error::Error, io, path::Path};

use keel_core::{read_legacy_entity_storage_directory, run_migrations_with_modules};
use keel_mod_wiki::{
    extract_legacy_wiki_images, extract_legacy_wiki_pages, import_legacy_wiki_image_files,
    import_legacy_wiki_pages_with_images, inspect_legacy_wiki_setup_noops, module_definition,
    validate_legacy_wiki_pages, validate_legacy_wiki_pages_with_images,
};
use sqlx::postgres::PgPoolOptions;

const MAX_RECORD_LENGTH: usize = 8 * 1024 * 1024;
const USAGE: &str = "usage: import-legacy-docs <storage-directory> --confirm-partial";

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let arguments = env::args().skip(1).collect::<Vec<_>>();
    let source = parse_arguments(&arguments).map_err(io::Error::other)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(import_source(source))
}

fn parse_arguments(arguments: &[String]) -> Result<&str, &'static str> {
    match arguments {
        [source, confirmation] if confirmation == "--confirm-partial" => Ok(source),
        _ => Err(USAGE),
    }
}

async fn import_source(source: &str) -> Result<(), Box<dyn Error>> {
    let (snapshot, source_report) =
        read_legacy_entity_storage_directory(source, MAX_RECORD_LENGTH)?;
    let candidate_records = snapshot
        .tags
        .values()
        .filter(|tags| tags.contains("wiki"))
        .count();
    let legacy_marker_tags_ignored = snapshot
        .tags
        .values()
        .filter(|tags| tags.contains("wiki") && tags.contains("legacy"))
        .count();
    let empty_user_tag_markers_ignored = snapshot
        .tags
        .values()
        .filter(|tags| tags.contains("wiki") && tags.contains("user-"))
        .count();
    let documents = extract_legacy_wiki_pages(&snapshot)?;
    let images = extract_legacy_wiki_images(&snapshot, &documents)?;
    validate_legacy_wiki_pages(&documents)?;
    let setup_noops = inspect_legacy_wiki_setup_noops(&snapshot)?;
    let source_key = source_key(source)?;
    let blob_directory = if images.is_empty() {
        None
    } else {
        Some(
            env::var_os("FILES_BLOB_DIR")
                .map(std::path::PathBuf::from)
                .ok_or_else(|| io::Error::other("FILES_BLOB_DIR must be set for Wiki images"))?,
        )
    };

    let database_url =
        env::var("DATABASE_URL").map_err(|_| io::Error::other("DATABASE_URL must be set"))?;
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&database_url)
        .await?;
    let modules = [keel_mod_files::module_definition(), module_definition()];
    run_migrations_with_modules(&pool, &modules, &["files".to_owned(), "wiki".to_owned()]).await?;
    let image_import = if let Some(blob_directory) = blob_directory {
        import_legacy_wiki_image_files(&pool, source_key, source, blob_directory, &images).await?
    } else {
        keel_mod_wiki::LegacyWikiImageImportReport::default()
    };
    let has_images = !images.is_empty();
    validate_legacy_wiki_pages_with_images(&documents, &image_import.file_refs).map_err(
        |error| {
            if has_images {
                wiki_import_failure_after_files(error)
            } else {
                io::Error::other(error)
            }
        },
    )?;
    let report = import_legacy_wiki_pages_with_images(&pool, &documents, &image_import.file_refs)
        .await
        .map_err(|error| {
            if has_images {
                wiki_import_failure_after_files(error)
            } else {
                io::Error::other(error)
            }
        })?;

    for file in &source_report.files {
        println!("source_file={} records={}", file.file_name, file.records);
    }
    println!(
        "legacy Wiki import: candidates={} legacy_marker_tags_ignored={} empty_user_tag_markers_ignored={} imported={} unchanged={} revisions_imported={} revisions_unchanged={} images_imported={} images_unchanged={} image_payload_bytes_verified={} page_image_links_imported={} page_image_links_unchanged={} revision_image_links_imported={} revision_image_links_unchanged={} empty_wikisetup_noop={} empty_mywikisetup_noop={} enable_public_pages_properties_ignored={} user_setup_access_properties_ignored={}",
        candidate_records,
        legacy_marker_tags_ignored,
        empty_user_tag_markers_ignored,
        report.inserted,
        report.unchanged,
        report.revisions_inserted,
        report.revisions_unchanged,
        image_import.files_inserted,
        image_import.files_unchanged,
        image_import.payload_bytes_verified,
        report.image_links_inserted,
        report.image_links_unchanged,
        report.revision_image_links_inserted,
        report.revision_image_links_unchanged,
        setup_noops.global_setup_records,
        setup_noops.user_setup_records,
        setup_noops.ignored_enable_public_pages_properties,
        setup_noops.ignored_access_properties
    );
    println!(
        "supported Wiki page and revision ACL modes and targets were imported; empty setup records were counted as response-equivalent no-ops but their storage/relations were not copied; legacy Wiki share entities/links, non-Wiki Files objects, other source entities, relationships, and unsupported histories remain unmigrated"
    );
    pool.close().await;
    Ok(())
}

fn wiki_import_failure_after_files(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!(
        "Wiki page import failed after Files rows and blobs remain committed; retry with the unchanged source snapshot after resolving any Wiki conflict, and do not manually delete files or blobs before reconciliation: {error}"
    ))
}

fn source_key(source: &str) -> Result<&str, io::Error> {
    let path = Path::new(source);
    let directory_name = path.file_name().and_then(|name| name.to_str());
    let key = if directory_name == Some("storage") {
        path.parent()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
    } else {
        directory_name
    };
    key.filter(|name| {
        !name.is_empty()
            && name.len() <= 80
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    })
    .ok_or_else(|| io::Error::other("source directory name must be a short ASCII key"))
}

#[cfg(test)]
mod tests {
    use super::{USAGE, parse_arguments, source_key, wiki_import_failure_after_files};

    #[test]
    fn legacy_document_import_requires_explicit_partial_confirmation() {
        let source = "/safe/storage".to_owned();
        assert_eq!(parse_arguments(std::slice::from_ref(&source)), Err(USAGE));
        assert_eq!(
            parse_arguments(&[source, "--confirm-partial".to_owned()]),
            Ok("/safe/storage")
        );
    }

    #[test]
    fn image_source_key_uses_only_a_valid_directory_basename() {
        assert_eq!(source_key("/safe/ahkpro-s1").unwrap(), "ahkpro-s1");
        assert_eq!(source_key("/safe/ahkpro-s1/storage").unwrap(), "ahkpro-s1");
        assert!(source_key("/safe/name with spaces").is_err());
        assert!(source_key("/").is_err());
    }

    #[test]
    fn reports_files_commit_when_wiki_import_fails_after_image_import() {
        let error = wiki_import_failure_after_files("page conflict");

        assert!(
            error
                .to_string()
                .contains("Files rows and blobs remain committed")
        );
        assert!(error.to_string().contains("unchanged source snapshot"));
        assert!(error.to_string().contains("page conflict"));
    }
}
