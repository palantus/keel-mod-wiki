use std::collections::{BTreeMap, BTreeSet};

use bson::Bson;
use keel_core::{
    AccessMode, LegacyEntityStorageRelation, LegacyEntityStorageSnapshot, ObjectAclRule,
};
use keel_mod_wiki::{
    LegacyWikiDocumentSnapshot, extract_legacy_wiki_pages, inspect_legacy_wiki_setup_noops,
    validate_legacy_wiki_pages,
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

fn acl_rule(right: &str, mode: AccessMode) -> ObjectAclRule {
    ObjectAclRule {
        right: right.to_owned(),
        mode,
        role_id: None,
        permission_id: None,
        user_ids: Vec::new(),
    }
}

#[test]
fn extracts_private_user_documents_and_ignores_legacy_access() {
    let mut snapshot = LegacyEntityStorageSnapshot::default();
    snapshot.tags.insert(
        1,
        BTreeSet::from([
            "wiki".to_owned(),
            "user-Æble".to_owned(),
            "user-doc".to_owned(),
            "user-guide".to_owned(),
            "user-gra\u{30a}".to_owned(),
        ]),
    );
    snapshot.properties.insert(
        1,
        BTreeMap::from([
            (
                "acl".to_owned(),
                Bson::String("r:private;w:private".to_owned()),
            ),
            ("access".to_owned(), Bson::Int32(1)),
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
            tags: vec![
                "doc".to_owned(),
                "grå".to_owned(),
                "guide".to_owned(),
                "æble".to_owned()
            ],
            linked_image_hashes: Vec::new(),
            linked_image_storage_ids: Vec::new(),
            revisions: Vec::new(),
            owner_id: "owner-id".to_owned(),
            author_id: "author-id".to_owned(),
            acl_rules: vec![
                acl_rule("r", AccessMode::Private),
                acl_rule("w", AccessMode::Private),
            ],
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
                acl_rules: vec![
                    acl_rule("r", AccessMode::Private),
                    acl_rule("w", AccessMode::Private)
                ],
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
                acl_rules: vec![
                    acl_rule("r", AccessMode::Shared),
                    acl_rule("w", AccessMode::Shared)
                ],
                read_access: "shared".to_owned(),
                write_access: "shared".to_owned(),
                created: "2026-03-04T05:06:07.890".to_owned(),
                modified: "2026-03-05T06:07:08.901".to_owned(),
            },
        ]
    );
}

#[test]
fn extracts_all_core_acl_modes_without_dropping_the_legacy_acl_string() {
    let mut snapshot = LegacyEntityStorageSnapshot::default();
    snapshot.tags.insert(1, BTreeSet::from(["wiki".to_owned()]));
    snapshot.properties.insert(
        1,
        BTreeMap::from([
            (
                "acl".to_owned(),
                Bson::String("r:public;w:role:editors;x:permission:wiki.edit".to_owned()),
            ),
            ("body".to_owned(), Bson::String("body".to_owned())),
            (
                "created".to_owned(),
                Bson::String("2026-03-04T05:06:07.890".to_owned()),
            ),
            ("id".to_owned(), Bson::String("policy-page".to_owned())),
            ("title".to_owned(), Bson::String("Policy".to_owned())),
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
    assert_eq!(page.read_access, "public");
    assert_eq!(page.write_access, "role");
    assert_eq!(page.acl_rules.len(), 3);
    assert_eq!(page.acl_rules[0], acl_rule("r", AccessMode::Public));
    assert_eq!(page.acl_rules[1].mode, AccessMode::Role);
    assert_eq!(page.acl_rules[1].role_id.as_deref(), Some("editors"));
    assert_eq!(page.acl_rules[2].mode, AccessMode::Permission);
    assert_eq!(
        page.acl_rules[2].permission_id.as_deref(),
        Some("wiki.edit")
    );
    assert!(validate_legacy_wiki_pages(&[page]).is_ok());
}

#[test]
fn extracts_user_and_inherited_acl_rules_with_their_exact_targets() {
    let mut snapshot = LegacyEntityStorageSnapshot::default();
    snapshot.tags.insert(1, BTreeSet::from(["wiki".to_owned()]));
    snapshot.properties.insert(
        1,
        BTreeMap::from([
            (
                "acl".to_owned(),
                Bson::String("r:users:reader-id;w:inherit".to_owned()),
            ),
            ("body".to_owned(), Bson::String("body".to_owned())),
            (
                "created".to_owned(),
                Bson::String("2026-03-04T05:06:07.890".to_owned()),
            ),
            ("id".to_owned(), Bson::String("targeted-page".to_owned())),
            ("title".to_owned(), Bson::String("Targeted".to_owned())),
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

    assert_eq!(page.read_access, "users");
    assert_eq!(page.write_access, "inherit");
    assert_eq!(page.acl_rules[0].user_ids, ["reader-id"]);
    assert_eq!(page.acl_rules[1], acl_rule("w", AccessMode::Inherit));
}

#[test]
fn extraction_error_diagnostics_include_storage_id_and_redact_source_values() {
    let storage_id = 987_654_321;
    let mut snapshot = LegacyEntityStorageSnapshot::default();
    snapshot
        .tags
        .insert(storage_id, BTreeSet::from(["wiki".to_owned()]));
    snapshot.properties.insert(
        storage_id,
        BTreeMap::from([
            (
                "acl".to_owned(),
                Bson::String("r:users:source-acl-target-marker".to_owned()),
            ),
            (
                "unexpected".to_owned(),
                Bson::String("source-unknown-property-marker".to_owned()),
            ),
            (
                "created".to_owned(),
                Bson::String("source-time-marker".to_owned()),
            ),
            (
                "id".to_owned(),
                Bson::String("source-page-id-marker".to_owned()),
            ),
            (
                "title".to_owned(),
                Bson::String("source-title-marker".to_owned()),
            ),
        ]),
    );
    let error = extract_legacy_wiki_pages(&snapshot).unwrap_err();
    assert!(error.contains("987654321"));
    assert!(error.contains("invalid unexpected"));
    for source_value in [
        "source-acl-target-marker",
        "source-unknown-property-marker",
        "source-time-marker",
        "source-page-id-marker",
        "source-title-marker",
    ] {
        assert!(!error.contains(source_value));
    }

    let mut setup = LegacyEntityStorageSnapshot::default();
    setup
        .tags
        .insert(storage_id, BTreeSet::from(["wikisetup".to_owned()]));
    setup.properties.insert(
        storage_id,
        BTreeMap::from([("source-property-marker".to_owned(), Bson::Null)]),
    );
    let setup_error = inspect_legacy_wiki_setup_noops(&setup).unwrap_err();
    assert!(setup_error.contains("987654321"));
    assert!(!setup_error.contains("source-property-marker"));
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
