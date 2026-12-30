use std::collections::{BTreeMap, BTreeSet};

use bson::Bson;
use keel_core::{LegacyEntityStorageRelation, LegacyEntityStorageSnapshot};
use keel_mod_files::FileRef;
use keel_mod_wiki::{
    extract_legacy_wiki_images, extract_legacy_wiki_pages, rewrite_legacy_wiki_image_references,
};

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
fn ignores_backup_job_relations_attached_to_a_wiki_page() {
    let mut snapshot = document_snapshot();
    snapshot
        .tags
        .insert(20, BTreeSet::from(["backupjob".to_owned()]));
    snapshot
        .tags
        .insert(21, BTreeSet::from(["backupjob".to_owned()]));
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 1,
        target_id: 20,
        relation: "job".to_owned(),
    });
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 21,
        target_id: 1,
        relation: "log".to_owned(),
    });

    let pages = extract_legacy_wiki_pages(&snapshot)
        .expect("each directed Wiki/Backup job edge may be ignored independently");

    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].id, "private-doc");
}

#[test]
fn ignores_outgoing_log_relation_on_a_wiki_page() {
    let mut snapshot = document_snapshot();
    snapshot
        .tags
        .insert(20, BTreeSet::from(["list".to_owned()]));
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 1,
        target_id: 20,
        relation: "log".to_owned(),
    });

    let pages =
        extract_legacy_wiki_pages(&snapshot).expect("outgoing Wiki page log relations are ignored");

    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].id, "private-doc");
}

#[test]
fn rejects_backup_job_relation_names_with_unrelated_endpoints_on_wiki_pages() {
    let mut snapshot = document_snapshot();
    snapshot
        .tags
        .insert(20, BTreeSet::from(["list".to_owned()]));
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 1,
        target_id: 20,
        relation: "job".to_owned(),
    });

    let error = extract_legacy_wiki_pages(&snapshot)
        .expect_err("job edges may be ignored only when they target a Backup job");
    assert!(error.contains("storage ID 1"));
    assert!(error.contains("relation"));

    snapshot.relations.clear();
    snapshot
        .tags
        .insert(21, BTreeSet::from(["list".to_owned()]));
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 21,
        target_id: 1,
        relation: "log".to_owned(),
    });
    let error = extract_legacy_wiki_pages(&snapshot)
        .expect_err("log edges may be ignored only when they come from a Backup job");
    assert!(error.contains("storage ID 1"));
    assert!(error.contains("relation"));
}

#[test]
fn extracts_page_revisions_as_history_and_defaults_missing_authors() {
    let mut snapshot = document_snapshot();
    snapshot.tags.insert(
        30,
        BTreeSet::from([
            "legacy".to_owned(),
            "user-".to_owned(),
            "user-revision".to_owned(),
            "wiki".to_owned(),
            "revision".to_owned(),
        ]),
    );
    snapshot.properties.insert(
        30,
        BTreeMap::from([
            (
                "acl".to_owned(),
                Bson::String("r:private;w:private".to_owned()),
            ),
            ("access".to_owned(), Bson::String("private".to_owned())),
            (
                "created".to_owned(),
                Bson::String("2024-01-01T00:00:00.000".to_owned()),
            ),
            ("id".to_owned(), Bson::String("private-doc".to_owned())),
            (
                "modified".to_owned(),
                Bson::String("2024-01-02T00:00:00.000".to_owned()),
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
    snapshot.tags.insert(
        31,
        BTreeSet::from(["wiki".to_owned(), "revision".to_owned()]),
    );
    snapshot
        .properties
        .insert(31, snapshot.properties.get(&30).unwrap().clone());
    snapshot.properties.get_mut(&31).unwrap().insert(
        "modified".to_owned(),
        Bson::String("2024-01-03T00:00:00.000".to_owned()),
    );
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 1,
        target_id: 31,
        relation: "revision".to_owned(),
    });
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 31,
        target_id: 30,
        relation: "revision".to_owned(),
    });
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 31,
        target_id: 10,
        relation: "owner".to_owned(),
    });
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 31,
        target_id: 11,
        relation: "author".to_owned(),
    });
    snapshot
        .relations
        .retain(|relation| !(relation.source_id == 31 && relation.relation == "author"));

    let documents = extract_legacy_wiki_pages(&snapshot)
        .expect("revision-to-revision links should not block importing page revisions");
    assert_eq!(documents.len(), 1);
    assert_eq!(documents[0].id, "private-doc");
    assert_eq!(documents[0].author_id, "author-id");
    assert_eq!(documents[0].revisions.len(), 2);
    assert_eq!(
        documents[0].revisions[0].modified,
        "2024-01-02T00:00:00.000"
    );
    assert_eq!(documents[0].revisions[0].author_id, "author-id");
    assert_eq!(
        documents[0].revisions[1].modified,
        "2024-01-03T00:00:00.000"
    );
    assert_eq!(documents[0].revisions[1].author_id, "owner-id");
    assert_eq!(documents[0].revisions[0].title, "private-doc");
    assert!(
        documents[0]
            .revisions
            .iter()
            .all(|revision| revision.body.is_empty())
    );
    assert_eq!(documents[0].revisions[0].tags, ["revision"]);
}

#[test]
fn rejects_revision_links_from_non_revision_sources() {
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
        source_id: 40,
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

    let error = extract_legacy_wiki_pages(&snapshot)
        .expect_err("only the exact page-parent revision edge is supported");
    assert!(error.contains("storage ID 30"));
    assert!(error.contains("relation"));
}

#[test]
fn rejects_revision_without_owner_even_when_author_is_missing() {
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
            (
                "created".to_owned(),
                Bson::String("2024-01-01T00:00:00.000".to_owned()),
            ),
            ("id".to_owned(), Bson::String("private-doc".to_owned())),
            (
                "modified".to_owned(),
                Bson::String("2024-01-02T00:00:00.000".to_owned()),
            ),
        ]),
    );
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 1,
        target_id: 30,
        relation: "revision".to_owned(),
    });

    let error = extract_legacy_wiki_pages(&snapshot)
        .expect_err("revision author fallback still requires a valid revision owner");
    assert!(error.contains("storage ID 30"));
    assert!(error.contains("owner"));
}

#[test]
fn uses_revision_author_as_owner_when_owner_relation_is_missing() {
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
            (
                "created".to_owned(),
                Bson::String("2024-01-01T00:00:00.000".to_owned()),
            ),
            ("id".to_owned(), Bson::String("private-doc".to_owned())),
            (
                "modified".to_owned(),
                Bson::String("2024-01-02T00:00:00.000".to_owned()),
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
        target_id: 11,
        relation: "author".to_owned(),
    });

    let pages = extract_legacy_wiki_pages(&snapshot)
        .expect("a valid revision author should supply its missing owner");

    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].revisions.len(), 1);
    assert_eq!(pages[0].revisions[0].author_id, "author-id");
}

#[test]
fn ignores_text_property_on_wiki_revision() {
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
            (
                "created".to_owned(),
                Bson::String("2024-01-03T00:00:00.000".to_owned()),
            ),
            ("id".to_owned(), Bson::String("private-doc".to_owned())),
            ("text".to_owned(), Bson::Int32(42)),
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

    let pages = extract_legacy_wiki_pages(&snapshot)
        .expect("the legacy text property on a Wiki revision is ignored");

    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].revisions.len(), 1);

    snapshot
        .properties
        .get_mut(&30)
        .expect("revision properties")
        .insert(
            "zz-unapproved".to_owned(),
            Bson::String("unread".to_owned()),
        );
    let error = extract_legacy_wiki_pages(&snapshot)
        .expect_err("unapproved revision properties must remain rejected");
    assert!(error.contains("storage ID 30"));
    assert!(error.contains("zz-unapproved"));
}

#[test]
fn ignores_timestamp_only_when_text_is_present_on_wiki_revision() {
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
            (
                "created".to_owned(),
                Bson::String("2024-01-03T00:00:00.000".to_owned()),
            ),
            ("id".to_owned(), Bson::String("private-doc".to_owned())),
            ("text".to_owned(), Bson::Int32(42)),
            ("timestamp".to_owned(), Bson::Int32(42)),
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

    let pages = extract_legacy_wiki_pages(&snapshot)
        .expect("timestamp is ignored with the owner-approved text property");

    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].revisions.len(), 1);

    snapshot
        .properties
        .get_mut(&30)
        .expect("revision properties")
        .insert(
            "zz-unapproved".to_owned(),
            Bson::String("unread".to_owned()),
        );
    let error = extract_legacy_wiki_pages(&snapshot)
        .expect_err("unapproved revision properties must remain rejected");
    assert!(error.contains("storage ID 30"));
    assert!(error.contains("zz-unapproved"));
}

#[test]
fn rejects_text_property_on_wiki_page() {
    let mut snapshot = document_snapshot();
    snapshot
        .properties
        .get_mut(&1)
        .expect("page properties")
        .insert("text".to_owned(), Bson::Int32(42));

    let error = extract_legacy_wiki_pages(&snapshot)
        .expect_err("the text exception is limited to Wiki revisions");

    assert!(error.contains("storage ID 1"));
    assert!(error.contains("text"));
}

#[test]
fn ignores_timestamp_property_on_wiki_page() {
    let mut snapshot = document_snapshot();
    snapshot
        .properties
        .get_mut(&1)
        .expect("page properties")
        .insert("timestamp".to_owned(), Bson::Int32(42));

    let pages = extract_legacy_wiki_pages(&snapshot)
        .expect("the legacy timestamp property on a Wiki page is ignored");

    assert_eq!(pages.len(), 1);

    snapshot
        .properties
        .get_mut(&1)
        .expect("page properties")
        .insert(
            "zz-unapproved".to_owned(),
            Bson::String("unread".to_owned()),
        );
    let error = extract_legacy_wiki_pages(&snapshot)
        .expect_err("other unknown Wiki page properties remain rejected");
    assert!(error.contains("storage ID 1"));
    assert!(error.contains("zz-unapproved"));
}

#[test]
fn rejects_timestamp_property_on_wiki_revision_without_text() {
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
            (
                "created".to_owned(),
                Bson::String("2024-01-03T00:00:00.000".to_owned()),
            ),
            ("id".to_owned(), Bson::String("private-doc".to_owned())),
            ("timestamp".to_owned(), Bson::Int32(42)),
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

    let error = extract_legacy_wiki_pages(&snapshot)
        .expect_err("timestamp is ignored only alongside the approved text property");

    assert!(error.contains("storage ID 30"));
    assert!(error.contains("timestamp"));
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
    assert_eq!(documents[0].linked_image_storage_ids, [20]);
    let images = extract_legacy_wiki_images(&snapshot, &documents).unwrap();
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].storage_id, 20);
    assert_eq!(images[0].hash, "legacyimagehash");
    assert_eq!(images[0].name, "image.png");
    assert_eq!(images[0].mime_type, "image/png");
    assert_eq!(images[0].size_bytes, 12);
    assert_eq!(images[0].owner_id, "owner-id");
    assert!(images[0].has_blob_payload);
}

#[test]
fn rewrites_legacy_image_urls_without_persisting_legacy_query_secrets() {
    let image_ref = FileRef::parse("0123456789abcdef0123456789abcdef").unwrap();
    let mappings = BTreeMap::from([("legacyimagehash".to_owned(), image_ref)]);
    let rewritten = rewrite_legacy_wiki_image_references(
        "![image](/img/legacyimagehash?shareKey=synthetic-secret)",
        &mappings,
    )
    .unwrap();

    assert_eq!(
        rewritten,
        "![image](/api/wiki/image/0123456789abcdef0123456789abcdef)"
    );
    assert!(!rewritten.contains("synthetic-secret"));
}

#[test]
fn rewrites_legacy_markdown_img_destinations_and_drops_complete_queries() {
    let first = FileRef::parse("0123456789abcdef0123456789abcdef").unwrap();
    let second = FileRef::parse("abcdef0123456789abcdef0123456789").unwrap();
    let mappings = BTreeMap::from([
        ("firsthash".to_owned(), first),
        ("secondhash".to_owned(), second),
    ]);
    let rewritten = rewrite_legacy_wiki_image_references(
        "Text /img/firsthash stays text; ![a](/img/firsthash?shareKey=secret&x=a%26b) and [link](/img/firsthash?linkKey=another-secret) and ![b](/img/secondhash?token=other#fragment)",
        &mappings,
    )
    .unwrap();

    assert_eq!(
        rewritten,
        "Text /img/firsthash stays text; ![a](/api/wiki/image/0123456789abcdef0123456789abcdef) and [link](/api/wiki/image/0123456789abcdef0123456789abcdef) and ![b](/api/wiki/image/abcdef0123456789abcdef0123456789)"
    );
    assert_eq!(
        rewrite_legacy_wiki_image_references(
            "![trailing](/img/firsthash?shareKey=secret&x=value#fragment",
            &mappings,
        )
        .unwrap(),
        "![trailing](/api/wiki/image/0123456789abcdef0123456789abcdef"
    );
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

#[test]
fn ignores_legacy_marker_tag_on_wiki_pages() {
    let mut snapshot = document_snapshot();
    snapshot
        .tags
        .get_mut(&1)
        .expect("document tags exist")
        .insert("legacy".to_owned());
    snapshot
        .tags
        .get_mut(&1)
        .expect("document tags exist")
        .insert("user-".to_owned());

    let pages = extract_legacy_wiki_pages(&snapshot)
        .expect("the legacy marker is metadata, not a user-facing Wiki tag");
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].tags, ["doc"]);

    snapshot
        .tags
        .get_mut(&1)
        .expect("document tags exist")
        .insert("unrecognized".to_owned());
    let error = extract_legacy_wiki_pages(&snapshot)
        .expect_err("unrecognized non-user tags must remain fail-closed");
    assert!(error.contains("storage ID 1"));
    assert!(error.contains("tag"));
}

#[test]
fn imports_wiki_page_with_missing_body_as_empty() {
    let mut snapshot = document_snapshot();
    snapshot
        .properties
        .get_mut(&1)
        .expect("document properties exist")
        .remove("body");

    let pages = extract_legacy_wiki_pages(&snapshot)
        .expect("a missing Wiki page body should map to an empty body");
    assert_eq!(pages.len(), 1);
    assert!(pages[0].body.is_empty());
}

#[test]
fn imports_wiki_page_with_missing_title_as_its_id() {
    let mut snapshot = document_snapshot();
    snapshot
        .properties
        .get_mut(&1)
        .expect("document properties exist")
        .remove("title");

    let pages = extract_legacy_wiki_pages(&snapshot)
        .expect("a missing Wiki page title should default to its ID");
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].title, "private-doc");
}

#[test]
fn imports_ownerless_wiki_pages_with_admin_as_owner_and_author() {
    let mut snapshot = document_snapshot();
    snapshot.relations.retain(|relation| {
        !(relation.source_id == 1
            && (relation.relation == "owner" || relation.relation == "author"))
    });

    let pages = extract_legacy_wiki_pages(&snapshot)
        .expect("an ownerless Wiki page with no author should default both to admin");
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].owner_id, "admin");
    assert_eq!(pages[0].author_id, "admin");
}

#[test]
fn imports_wiki_page_with_missing_author_as_its_owner() {
    let mut snapshot = document_snapshot();
    snapshot
        .relations
        .retain(|relation| !(relation.source_id == 1 && relation.relation == "author"));

    let pages = extract_legacy_wiki_pages(&snapshot)
        .expect("a missing Wiki page author should default to its owner");
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].owner_id, "owner-id");
    assert_eq!(pages[0].author_id, "owner-id");
}

#[test]
fn rejects_invalid_page_author_instead_of_defaulting_to_owner() {
    let mut snapshot = document_snapshot();
    snapshot
        .tags
        .get_mut(&11)
        .expect("author tags exist")
        .remove("user");

    let error = extract_legacy_wiki_pages(&snapshot)
        .expect_err("a present invalid author relation must not use the owner fallback");
    assert!(error.contains("storage ID 1"));
    assert!(error.contains("author"));
}

#[test]
fn rejects_multiple_page_author_relations_instead_of_defaulting_to_owner() {
    let mut snapshot = document_snapshot();
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 1,
        target_id: 10,
        relation: "author".to_owned(),
    });

    let error = extract_legacy_wiki_pages(&snapshot)
        .expect_err("multiple page authors must not use the owner fallback");
    assert!(error.contains("storage ID 1"));
    assert!(error.contains("author"));
}

#[test]
fn rejects_invalid_revision_author_instead_of_defaulting_to_owner() {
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
            (
                "created".to_owned(),
                Bson::String("2024-01-01T00:00:00.000".to_owned()),
            ),
            ("id".to_owned(), Bson::String("private-doc".to_owned())),
            (
                "modified".to_owned(),
                Bson::String("2024-01-02T00:00:00.000".to_owned()),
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
    snapshot
        .tags
        .get_mut(&11)
        .expect("author tags exist")
        .remove("user");

    let error = extract_legacy_wiki_pages(&snapshot)
        .expect_err("a present invalid revision author must not use the owner fallback");
    assert!(error.contains("storage ID 30"));
    assert!(error.contains("author"));
}

#[test]
fn rejects_wiki_pages_with_multiple_owner_relations() {
    let mut snapshot = document_snapshot();
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 1,
        target_id: 11,
        relation: "owner".to_owned(),
    });

    let error = extract_legacy_wiki_pages(&snapshot)
        .expect_err("only pages with no owner relation may default to admin");
    assert!(error.contains("storage ID 1"));
    assert!(error.contains("owner"));
}

#[test]
fn imports_mixed_passec_wiki_revision_while_ignoring_passec_properties() {
    let mut snapshot = document_snapshot();
    snapshot.tags.insert(
        30,
        BTreeSet::from([
            "passec-entry".to_owned(),
            "wiki".to_owned(),
            "revision".to_owned(),
        ]),
    );
    snapshot.properties.insert(
        30,
        BTreeMap::from([
            (
                "content".to_owned(),
                Bson::String("opaque event payload".to_owned()),
            ),
            (
                "created".to_owned(),
                Bson::String("2024-01-03T00:00:00.000".to_owned()),
            ),
            ("id".to_owned(), Bson::String("private-doc".to_owned())),
            (
                "modified".to_owned(),
                Bson::String("2024-01-04T00:00:00.000".to_owned()),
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

    let pages = extract_legacy_wiki_pages(&snapshot)
        .expect("a mixed revision should be projected into Wiki without PassSec fields");

    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].revisions.len(), 1);
    assert_eq!(pages[0].revisions[0].title, "private-doc");
    assert_eq!(pages[0].revisions[0].body, "");
    assert_eq!(pages[0].revisions[0].author_id, "owner-id");
}

#[test]
fn rejects_unknown_property_on_mixed_passec_wiki_revision() {
    let mut snapshot = document_snapshot();
    snapshot.tags.insert(
        30,
        BTreeSet::from([
            "passec-entry".to_owned(),
            "wiki".to_owned(),
            "revision".to_owned(),
        ]),
    );
    snapshot.properties.insert(
        30,
        BTreeMap::from([
            (
                "created".to_owned(),
                Bson::String("2024-01-03T00:00:00.000".to_owned()),
            ),
            ("id".to_owned(), Bson::String("private-doc".to_owned())),
            (
                "unrelated".to_owned(),
                Bson::String("unsupported".to_owned()),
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

    let error = extract_legacy_wiki_pages(&snapshot)
        .expect_err("only the known PassSec properties may be ignored");

    assert!(error.contains("storage ID 30"));
    assert!(error.contains("unrelated"));
}
