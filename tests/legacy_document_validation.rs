use std::collections::BTreeMap;

use keel_mod_files::FileRef;
use keel_mod_wiki::{
    LegacyWikiDocumentImportError, LegacyWikiDocumentSnapshot, validate_legacy_wiki_pages,
    validate_legacy_wiki_pages_with_images,
};

fn document() -> LegacyWikiDocumentSnapshot {
    LegacyWikiDocumentSnapshot {
        id: "legacy-doc".to_owned(),
        title: "Legacy doc".to_owned(),
        body: "A **formatted** paragraph".to_owned(),
        tags: vec!["doc".to_owned()],
        linked_image_hashes: Vec::new(),
        linked_image_storage_ids: Vec::new(),
        revisions: Vec::new(),
        owner_id: "owner-id".to_owned(),
        author_id: "author-id".to_owned(),
        read_access: "private".to_owned(),
        write_access: "private".to_owned(),
        created: "2024-02-29T23:59:59.999".to_owned(),
        modified: "2024-03-01T00:00:00.000".to_owned(),
    }
}

#[test]
fn validates_legacy_documents_without_database_access() {
    assert!(validate_legacy_wiki_pages(&[document()]).is_ok());
}

#[test]
fn rejects_impossible_legacy_document_timestamp_before_database_work() {
    let mut invalid = document();
    invalid.created = "2024-02-30T12:00:00.000".to_owned();
    assert!(matches!(
        validate_legacy_wiki_pages(&[invalid]),
        Err(LegacyWikiDocumentImportError::InvalidSnapshot {
            field: "created",
            ..
        })
    ));
}

#[test]
fn validates_image_links_only_when_every_legacy_hash_has_one_opaque_file_ref() {
    let mut image_page = document();
    image_page.body = "![image](/img/legacyimage)".to_owned();
    image_page.linked_image_hashes = vec!["legacyimage".to_owned()];
    let file_ref = FileRef::parse("0123456789abcdef0123456789abcdef").unwrap();
    let image_refs = BTreeMap::from([("legacyimage".to_owned(), file_ref)]);

    assert!(validate_legacy_wiki_pages_with_images(&[image_page.clone()], &image_refs).is_ok());
    assert!(matches!(
        validate_legacy_wiki_pages_with_images(&[image_page], &BTreeMap::new()),
        Err(LegacyWikiDocumentImportError::InvalidSnapshot {
            field: "image mapping",
            ..
        })
    ));
}
