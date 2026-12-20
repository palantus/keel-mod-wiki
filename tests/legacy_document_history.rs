use std::collections::{BTreeMap, BTreeSet};

use bson::Bson;
use keel_core::{
    LegacyEntityStorageHistoryEntry, LegacyEntityStorageRelation, LegacyEntityStorageSnapshot,
};
use keel_mod_wiki::extract_legacy_user_documents;

fn document_snapshot_with_history() -> LegacyEntityStorageSnapshot {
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
            ("body".to_owned(), Bson::String("Current body".to_owned())),
            (
                "created".to_owned(),
                Bson::String("2024-01-01T00:00:00.000".to_owned()),
            ),
            (
                "html".to_owned(),
                Bson::String("<p>Current body</p>".to_owned()),
            ),
            ("id".to_owned(), Bson::String("history-doc".to_owned())),
            (
                "modified".to_owned(),
                Bson::String("2024-01-02T00:00:00.000".to_owned()),
            ),
            ("title".to_owned(), Bson::String("History doc".to_owned())),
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
    snapshot.history.insert(
        1,
        vec![LegacyEntityStorageHistoryEntry {
            entry_type: "property".to_owned(),
            data: Bson::String("previous body".to_owned()),
            timestamp: "2023-12-31T23:59:59.000".to_owned(),
        }],
    );
    snapshot
}

#[test]
fn rejects_user_documents_with_unmapped_history() {
    let snapshot = document_snapshot_with_history();
    let error = extract_legacy_user_documents(&snapshot)
        .expect_err("documents with unmapped revision history must not be silently imported");
    assert!(error.contains("history"));
}
