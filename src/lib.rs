use keel_core::{DataTypeDefinition, ModuleDefinition};
use keel_mod_files::FilesProvider;
use std::sync::LazyLock;

mod acl;
mod api;
mod legacy_entity_storage_import;
mod tags;

pub use legacy_entity_storage_import::{
    LegacyWikiAclDefaultImportError, LegacyWikiAclDefaultImportReport,
    LegacyWikiDocumentImportError, LegacyWikiDocumentImportReport, LegacyWikiDocumentSnapshot,
    LegacyWikiImageImportReport, LegacyWikiImageSnapshot, LegacyWikiRevisionSnapshot,
    LegacyWikiSetupNoopReport, extract_legacy_wiki_images, extract_legacy_wiki_pages,
    import_legacy_wiki_acl_defaults, import_legacy_wiki_image_files, import_legacy_wiki_pages,
    import_legacy_wiki_pages_with_images, inspect_legacy_wiki_setup_noops,
    rewrite_legacy_wiki_image_references, validate_legacy_wiki_pages,
    validate_legacy_wiki_pages_with_images,
};

pub const MANIFEST_YAML: &str = include_str!("../keel.mod.yaml");

static MIGRATOR: LazyLock<sqlx::migrate::Migrator> = LazyLock::new(|| {
    let mut migrator = sqlx::migrate!("./migrations");
    migrator.dangerous_set_table_name("_sqlx_wiki_migrations");
    migrator
});

/// Register Wiki routes, persistence and browser assets with a site package.
pub fn module_definition() -> ModuleDefinition {
    module_definition_with_files_provider(FilesProvider::new())
}

/// Register Wiki around the same Files provider supplied to the Files module.
pub fn module_definition_with_files_provider(files: FilesProvider) -> ModuleDefinition {
    ModuleDefinition::new("wiki", MANIFEST_YAML, api::open_routes(), None)
        .with_version(env!("CARGO_PKG_VERSION"))
        .with_openapi_fragment(include_str!("api/openapi.yaml"))
        .with_authenticated_routes(api::authenticated_routes(files.clone()))
        .requires_module("files")
        .with_permission_routes("wiki.read", api::read_routes())
        .with_permission_routes("wiki.edit", api::write_routes(files.clone()))
        .with_large_body_permission_routes(
            "wiki.edit",
            api::large_body_write_routes(files),
            api::MAX_IMAGE_UPLOAD_BODY_BYTES,
        )
        .with_permission_routes("wiki.setup", api::setup_routes())
        .with_data_type(
            DataTypeDefinition::new("wiki", "Wiki page", "wiki", "id", "title")
                .with_ui_path("wiki")
                .with_permission("wiki.read")
                .with_default_acl("r:shared;w:shared"),
        )
        .with_migrations(&MIGRATOR)
        .with_web_assets(std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("www"))
}

#[cfg(test)]
mod tests {
    use super::MANIFEST_YAML;
    use keel_core::parse_mod_manifest;

    #[test]
    fn setup_route_precedes_the_general_wiki_page_route() {
        let manifest = parse_mod_manifest("wiki", MANIFEST_YAML).unwrap();
        let setup_index = manifest
            .routes
            .iter()
            .position(|route| route.path.as_deref() == Some("/wiki/setup"))
            .unwrap();
        let general_wiki_index = manifest
            .routes
            .iter()
            .position(|route| route.regexp.as_deref() == Some("^/wiki/([a-zA-Z0-9-]+)"))
            .unwrap();

        assert!(setup_index < general_wiki_index);
    }

    #[test]
    fn documents_page_overrides_its_path_derived_title() {
        let page = include_str!("../www/pages/wiki-docs.mjs");
        assert!(page.contains("setPageTitle(\"Documents\")"));
    }

    #[test]
    fn documents_page_labels_owned_documents_as_mine() {
        let page = include_str!("../www/pages/wiki-docs.mjs");
        assert!(page.contains("<h2>Mine</h2>"));
        assert!(!page.contains("<h2>My documents:</h2>"));
    }
}
