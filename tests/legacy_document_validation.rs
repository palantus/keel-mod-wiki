use keel_mod_wiki::{
    LegacyWikiDocumentImportError, LegacyWikiDocumentSnapshot, validate_legacy_wiki_pages,
};

fn document() -> LegacyWikiDocumentSnapshot {
    LegacyWikiDocumentSnapshot {
        id: "legacy-doc".to_owned(),
        title: "Legacy doc".to_owned(),
        body: "A **formatted** paragraph".to_owned(),
        tags: vec!["doc".to_owned()],
        linked_image_hashes: Vec::new(),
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
