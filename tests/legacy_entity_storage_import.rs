use std::collections::{BTreeMap, BTreeSet};

use bson::Bson;
use keel_core::{LegacyEntityStorageRelation, LegacyEntityStorageSnapshot};
use keel_mod_wiki::{
    LegacyWikiDocumentSnapshot, extract_legacy_wiki_pages, validate_legacy_wiki_pages,
};

fn user_entity(snapshot: &mut LegacyEntityStorageSnapshot, storage_id: u64, id: &str) {
    snapshot
        .tags
        .insert(storage_id, BTreeSet::from(["user".to_owned()]));
    snapshot.properties.insert(
        storage_id,
        BTreeMap::from([("id".to_owned(), Bson::String(id.to_owned()))]),
    );
}

#[test]
fn extracts_private_user_documents_and_preserves_body_and_user_tags() {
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
            ("id".to_owned(), Bson::String("legacy-doc".to_owned())),
            (
                "modified".to_owned(),
                Bson::String("2026-03-05T06:07:08.901".to_owned()),
            ),
            ("title".to_owned(), Bson::String("Legacy doc".to_owned())),
        ]),
    );
    user_entity(&mut snapshot, 10, "owner-id");
    user_entity(&mut snapshot, 11, "author-id");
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

    let documents = extract_legacy_wiki_pages(&snapshot).unwrap();

    assert_eq!(
        documents,
        [LegacyWikiDocumentSnapshot {
            id: "legacy-doc".to_owned(),
            title: "Legacy doc".to_owned(),
            body: "A **formatted** paragraph".to_owned(),
            tags: vec!["doc".to_owned(), "guide".to_owned()],
            linked_image_hashes: Vec::new(),
            linked_image_storage_ids: Vec::new(),
            revisions: Vec::new(),
            owner_id: "owner-id".to_owned(),
            author_id: "author-id".to_owned(),
            read_access: "private".to_owned(),
            write_access: "private".to_owned(),
            created: "2026-03-04T05:06:07.890".to_owned(),
            modified: "2026-03-05T06:07:08.901".to_owned(),
        }]
    );
}

#[test]
fn extracts_unlabelled_wiki_pages_with_supported_private_and_shared_acls() {
    let mut snapshot = LegacyEntityStorageSnapshot::default();
    for (storage_id, id, acl) in [
        (1, "private-page", "r:private;w:private"),
        (2, "shared-page", "r:shared;w:shared"),
    ] {
        snapshot
            .tags
            .insert(storage_id, BTreeSet::from(["wiki".to_owned()]));
        snapshot.properties.insert(
            storage_id,
            BTreeMap::from([
                ("acl".to_owned(), Bson::String(acl.to_owned())),
                ("body".to_owned(), Bson::String("body".to_owned())),
                (
                    "created".to_owned(),
                    Bson::String("2026-03-04T05:06:07.890".to_owned()),
                ),
                ("id".to_owned(), Bson::String(id.to_owned())),
                (
                    "modified".to_owned(),
                    Bson::String("2026-03-05T06:07:08.901".to_owned()),
                ),
                ("title".to_owned(), Bson::String(id.to_owned())),
            ]),
        );
        snapshot.relations.insert(LegacyEntityStorageRelation {
            source_id: storage_id,
            target_id: 10,
            relation: "owner".to_owned(),
        });
        snapshot.relations.insert(LegacyEntityStorageRelation {
            source_id: storage_id,
            target_id: 11,
            relation: "author".to_owned(),
        });
    }
    user_entity(&mut snapshot, 10, "owner-id");
    user_entity(&mut snapshot, 11, "author-id");

    let pages = extract_legacy_wiki_pages(&snapshot).unwrap();
    assert!(validate_legacy_wiki_pages(&pages).is_ok());

    assert_eq!(
        pages,
        [
            LegacyWikiDocumentSnapshot {
                id: "private-page".to_owned(),
                title: "private-page".to_owned(),
                body: "body".to_owned(),
                tags: Vec::new(),
                linked_image_hashes: Vec::new(),
                linked_image_storage_ids: Vec::new(),
                revisions: Vec::new(),
                owner_id: "owner-id".to_owned(),
                author_id: "author-id".to_owned(),
                read_access: "private".to_owned(),
                write_access: "private".to_owned(),
                created: "2026-03-04T05:06:07.890".to_owned(),
                modified: "2026-03-05T06:07:08.901".to_owned(),
            },
            LegacyWikiDocumentSnapshot {
                id: "shared-page".to_owned(),
                title: "shared-page".to_owned(),
                body: "body".to_owned(),
                tags: Vec::new(),
                linked_image_hashes: Vec::new(),
                linked_image_storage_ids: Vec::new(),
                revisions: Vec::new(),
                owner_id: "owner-id".to_owned(),
                author_id: "author-id".to_owned(),
                read_access: "shared".to_owned(),
                write_access: "shared".to_owned(),
                created: "2026-03-04T05:06:07.890".to_owned(),
                modified: "2026-03-05T06:07:08.901".to_owned(),
            },
        ]
    );
}

#[test]
fn uses_created_time_when_a_new_legacy_page_has_no_modified_property() {
    let mut snapshot = LegacyEntityStorageSnapshot::default();
    snapshot.tags.insert(1, BTreeSet::from(["wiki".to_owned()]));
    snapshot.properties.insert(
        1,
        BTreeMap::from([
            (
                "acl".to_owned(),
                Bson::String("r:private;w:private".to_owned()),
            ),
            ("body".to_owned(), Bson::String("body".to_owned())),
            (
                "created".to_owned(),
                Bson::String("2026-03-04T05:06:07.890".to_owned()),
            ),
            ("id".to_owned(), Bson::String("new-page".to_owned())),
            ("title".to_owned(), Bson::String("New page".to_owned())),
        ]),
    );
    user_entity(&mut snapshot, 10, "owner-id");
    user_entity(&mut snapshot, 11, "author-id");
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

    let page = extract_legacy_wiki_pages(&snapshot).unwrap().remove(0);

    assert_eq!(page.modified, page.created);
}
