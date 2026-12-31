use std::collections::BTreeMap;

use keel_core::{AccessMode, ObjectAclRule};

use keel_mod_files::FileRef;
use keel_mod_wiki::{
    LegacyWikiDocumentImportError, LegacyWikiDocumentSnapshot, LegacyWikiImageSnapshot,
    LegacyWikiRevisionSnapshot, validate_legacy_wiki_pages, validate_legacy_wiki_pages_with_images,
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
        acl_rules: vec![
            ObjectAclRule {
                right: "r".to_owned(),
                mode: AccessMode::Private,
                role_id: None,
                permission_id: None,
                user_ids: Vec::new(),
            },
            ObjectAclRule {
                right: "w".to_owned(),
                mode: AccessMode::Private,
                role_id: None,
                permission_id: None,
                user_ids: Vec::new(),
            },
        ],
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
fn validates_danish_unicode_user_tags() {
    let mut page = document();
    page.tags = vec!["fødselsdag-æøå".to_owned()];

    assert!(validate_legacy_wiki_pages(&[page]).is_ok());
}

#[test]
fn rejects_non_danish_unicode_user_tags() {
    let mut page = document();
    page.tags = vec!["café".to_owned()];

    assert!(validate_legacy_wiki_pages(&[page]).is_err());
}

#[test]
fn debug_output_redacts_source_values_identifiers_and_acl_targets() {
    let mut page = document();
    page.id = "source-page-id-marker".to_owned();
    page.title = "source-title-marker".to_owned();
    page.body = "source-body-marker".to_owned();
    page.owner_id = "source-owner-id-marker".to_owned();
    page.author_id = "source-author-id-marker".to_owned();
    page.acl_rules[0].user_ids = vec!["source-acl-target-marker".to_owned()];
    page.revisions.push(LegacyWikiRevisionSnapshot {
        title: "source-revision-title-marker".to_owned(),
        body: "source-revision-body-marker".to_owned(),
        tags: vec!["source-revision-tag-marker".to_owned()],
        author_id: "source-revision-author-marker".to_owned(),
        acl_rules: vec![ObjectAclRule {
            right: "r".to_owned(),
            mode: AccessMode::Users,
            role_id: None,
            permission_id: None,
            user_ids: vec!["source-revision-acl-target-marker".to_owned()],
        }],
        read_access: "users".to_owned(),
        write_access: "private".to_owned(),
        modified: "2026-03-01T00:00:00.000".to_owned(),
    });
    let page_debug = format!("{page:?}");
    for source_value in [
        "source-page-id-marker",
        "source-title-marker",
        "source-body-marker",
        "source-owner-id-marker",
        "source-author-id-marker",
        "source-acl-target-marker",
        "source-revision-title-marker",
        "source-revision-body-marker",
        "source-revision-tag-marker",
        "source-revision-author-marker",
        "source-revision-acl-target-marker",
    ] {
        assert!(!page_debug.contains(source_value));
    }
    let database_error = LegacyWikiDocumentImportError::Database(sqlx::Error::Protocol(
        "source-database-detail-marker".to_owned(),
    ));
    assert!(!format!("{database_error:?}").contains("source-database-detail-marker"));

    let image = LegacyWikiImageSnapshot {
        storage_id: 987_654_321,
        hash: "source-image-hash-marker".to_owned(),
        name: "source-image-name-marker".to_owned(),
        mime_type: "image/source-marker".to_owned(),
        size_bytes: 123,
        owner_id: "source-image-owner-marker".to_owned(),
        created: "2026-03-01T00:00:00.000".to_owned(),
        has_blob_payload: true,
    };
    let image_debug = format!("{image:?}");
    for source_value in [
        "987654321",
        "source-image-hash-marker",
        "source-image-name-marker",
        "image/source-marker",
        "source-image-owner-marker",
    ] {
        assert!(!image_debug.contains(source_value));
    }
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
