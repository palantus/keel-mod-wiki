use std::collections::{BTreeMap, BTreeSet};

use bson::Bson;
use keel_core::{LegacyEntityStorageRelation, LegacyEntityStorageSnapshot};
use keel_mod_wiki::{LegacyWikiDocumentSnapshot, extract_legacy_user_documents};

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

    let documents = extract_legacy_user_documents(&snapshot).unwrap();

    assert_eq!(
        documents,
        [LegacyWikiDocumentSnapshot {
            id: "legacy-doc".to_owned(),
            title: "Legacy doc".to_owned(),
            body: "A **formatted** paragraph".to_owned(),
            tags: vec!["doc".to_owned(), "guide".to_owned()],
            owner_id: "owner-id".to_owned(),
            author_id: "author-id".to_owned(),
            read_access: "private".to_owned(),
            write_access: "private".to_owned(),
            created: "2026-03-04T05:06:07.890".to_owned(),
            modified: "2026-03-05T06:07:08.901".to_owned(),
        }]
    );
}
