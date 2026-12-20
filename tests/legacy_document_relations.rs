use std::collections::{BTreeMap, BTreeSet};

use bson::Bson;
use keel_core::{LegacyEntityStorageRelation, LegacyEntityStorageSnapshot};
use keel_mod_wiki::extract_legacy_user_documents;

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

    let error = extract_legacy_user_documents(&snapshot)
        .expect_err("unmapped inbound relationships must not be silently discarded");
    assert!(error.contains("relation"));
}

#[test]
fn rejects_user_doc_tags_without_a_wiki_entity_tag() {
    let mut snapshot = document_snapshot();
    snapshot
        .tags
        .get_mut(&1)
        .expect("document tags exist")
        .remove("wiki");

    let error = extract_legacy_user_documents(&snapshot)
        .expect_err("user-doc is a user tag and does not establish a Wiki page");
    assert!(error.contains("tag"));
}
