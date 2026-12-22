use std::collections::{BTreeMap, BTreeSet};

use bson::Bson;
use keel_core::{LegacyEntityStorageRelation, LegacyEntityStorageSnapshot};
use keel_mod_wiki::extract_legacy_wiki_pages;

fn document_snapshot() -> LegacyEntityStorageSnapshot {
    let mut snapshot = LegacyEntityStorageSnapshot::default();
    snapshot.tags.insert(
        1,
        BTreeSet::from(["wiki".to_owned(), "user-doc".to_owned()]),
    );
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
                Bson::String("2024-01-01T00:00:00.000".to_owned()),
            ),
            ("id".to_owned(), Bson::String("private-doc".to_owned())),
            (
                "modified".to_owned(),
                Bson::String("2024-01-02T00:00:00.000".to_owned()),
            ),
            ("title".to_owned(), Bson::String("Private doc".to_owned())),
        ]),
    );
    for (storage_id, id) in [(10, "owner-id"), (11, "author-id")] {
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

#[test]
fn rejects_unmapped_relations_pointing_to_a_user_document() {
    let mut snapshot = document_snapshot();
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 20,
        target_id: 1,
        relation: "references".to_owned(),
    });

    let error = extract_legacy_wiki_pages(&snapshot)
        .expect_err("unmapped inbound relationships must not be silently discarded");
    assert!(error.contains("relation"));
}

#[test]
fn extracts_page_revisions_as_history_instead_of_duplicate_pages() {
    let mut snapshot = document_snapshot();
    snapshot.tags.insert(
        30,
        BTreeSet::from(["wiki".to_owned(), "revision".to_owned()]),
    );
    snapshot.properties.insert(
        30,
        BTreeMap::from([
            (
                "acl".to_owned(),
                Bson::String("r:private;w:private".to_owned()),
            ),
            ("body".to_owned(), Bson::String("previous body".to_owned())),
            (
                "created".to_owned(),
                Bson::String("2024-01-01T00:00:00.000".to_owned()),
            ),
            ("id".to_owned(), Bson::String("private-doc".to_owned())),
            (
                "modified".to_owned(),
                Bson::String("2024-01-02T00:00:00.000".to_owned()),
            ),
            (
                "title".to_owned(),
                Bson::String("Previous title".to_owned()),
            ),
        ]),
    );
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 1,
        target_id: 30,
        relation: "revision".to_owned(),
    });
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 30,
        target_id: 10,
        relation: "owner".to_owned(),
    });
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 30,
        target_id: 11,
        relation: "author".to_owned(),
    });

    let documents = extract_legacy_wiki_pages(&snapshot).unwrap();
    assert_eq!(documents.len(), 1);
    assert_eq!(documents[0].id, "private-doc");
    assert_eq!(documents[0].revisions.len(), 1);
    assert_eq!(documents[0].revisions[0].title, "Previous title");
    assert_eq!(documents[0].revisions[0].body, "previous body");
}

#[test]
fn extracts_page_image_relations_as_legacy_image_hashes() {
    let mut snapshot = document_snapshot();
    snapshot
        .tags
        .insert(20, BTreeSet::from(["wiki-image".to_owned()]));
    snapshot.properties.insert(
        20,
        BTreeMap::from([
            (
                "hash".to_owned(),
                Bson::String("legacyimagehash".to_owned()),
            ),
            ("mime".to_owned(), Bson::String("image/png".to_owned())),
            ("name".to_owned(), Bson::String("image.png".to_owned())),
            (
                "shareKey".to_owned(),
                Bson::String("not-retained".to_owned()),
            ),
            ("size".to_owned(), Bson::Int32(12)),
            (
                "timestamp".to_owned(),
                Bson::String("2024-01-01T00:00:00.000".to_owned()),
            ),
        ]),
    );
    snapshot.blobs.insert(20);
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 1,
        target_id: 20,
        relation: "image".to_owned(),
    });
    snapshot.properties.get_mut(&1).unwrap().insert(
        "body".to_owned(),
        Bson::String("![image](/img/legacyimagehash)".to_owned()),
    );

    let documents = extract_legacy_wiki_pages(&snapshot).unwrap();
    assert_eq!(documents.len(), 1);
    assert_eq!(documents[0].linked_image_hashes, ["legacyimagehash"]);
}

#[test]
fn ignores_user_doc_tags_without_a_wiki_entity_tag() {
    let mut snapshot = document_snapshot();
    snapshot
        .tags
        .get_mut(&1)
        .expect("document tags exist")
        .remove("wiki");

    let pages = extract_legacy_wiki_pages(&snapshot)
        .expect("non-Wiki user tags are outside the Wiki importer");
    assert!(pages.is_empty());
}
