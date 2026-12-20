use std::{env, error::Error, io};

use keel_core::{read_legacy_entity_storage_directory, run_migrations_with_modules};
use keel_mod_wiki::{
    extract_legacy_user_documents, import_legacy_user_documents, module_definition,
    validate_legacy_user_documents,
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
        .filter(|tags| tags.contains("user-doc"))
        .count();
    let documents = extract_legacy_user_documents(&snapshot)?;
    validate_legacy_user_documents(&documents)?;

    let database_url =
        env::var("DATABASE_URL").map_err(|_| io::Error::other("DATABASE_URL must be set"))?;
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&database_url)
        .await?;
    let modules = [module_definition()];
    run_migrations_with_modules(&pool, &modules, &["wiki".to_owned()]).await?;
    let report = import_legacy_user_documents(&pool, &documents).await?;

    for file in &source_report.files {
        println!("source_file={} records={}", file.file_name, file.records);
    }
    println!(
        "legacy Wiki user-doc import: candidates={} imported={} unchanged={}",
        candidate_records, report.inserted, report.unchanged
    );
    println!(
        "only supported private user-doc records were imported; other source entities, relationships, histories, and blob payloads remain unmigrated"
    );
    pool.close().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{USAGE, parse_arguments};

    #[test]
    fn legacy_document_import_requires_explicit_partial_confirmation() {
        let source = "/safe/storage".to_owned();
        assert_eq!(parse_arguments(std::slice::from_ref(&source)), Err(USAGE));
        assert_eq!(
            parse_arguments(&[source, "--confirm-partial".to_owned()]),
            Ok("/safe/storage")
        );
    }
}
