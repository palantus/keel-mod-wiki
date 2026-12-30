use std::collections::{BTreeMap, BTreeSet};

use bson::Bson;
use keel_core::{LegacyEntityStorageRelation, LegacyEntityStorageSnapshot};
use keel_mod_wiki::extract_legacy_wiki_pages;

fn mixed_snapshot() -> LegacyEntityStorageSnapshot {
    let mut snapshot = LegacyEntityStorageSnapshot::default();
    snapshot.tags.insert(1, BTreeSet::from(["wiki".to_owned()]));
    snapshot.properties.insert(
        1,
        BTreeMap::from([
            (
                "created".to_owned(),
                Bson::String("2024-01-01T00:00:00.000".to_owned()),
            ),
            ("id".to_owned(), Bson::String("private-doc".to_owned())),
        ]),
    );
    snapshot
        .tags
        .insert(10, BTreeSet::from(["user".to_owned()]));
    snapshot.properties.insert(
        10,
        BTreeMap::from([("id".to_owned(), Bson::String("owner-id".to_owned()))]),
    );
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
                Bson::String("2024-01-02T00:00:00.000".to_owned()),
            ),
            ("id".to_owned(), Bson::String("private-doc".to_owned())),
        ]),
    );
    snapshot
        .tags
        .insert(40, BTreeSet::from(["passec-bucket".to_owned()]));
    for (source_id, target_id, relation) in
        [(1, 30, "revision"), (30, 10, "owner"), (40, 30, "entry")]
    {
        snapshot.relations.insert(LegacyEntityStorageRelation {
            source_id,
            target_id,
            relation: relation.to_owned(),
        });
    }
    snapshot
}

#[test]
fn imports_mixed_wiki_revision_with_its_passec_bucket_and_known_log_relations() {
    let mut snapshot = mixed_snapshot();
    snapshot
        .tags
        .insert(50, BTreeSet::from(["backupjob".to_owned()]));
    snapshot
        .tags
        .insert(51, BTreeSet::from(["backupjob".to_owned()]));
    snapshot
        .tags
        .insert(52, BTreeSet::from(["passec-entry".to_owned()]));
    for source_id in [50, 51, 52] {
        snapshot.relations.insert(LegacyEntityStorageRelation {
            source_id,
            target_id: 30,
            relation: "log".to_owned(),
        });
    }

    let pages = extract_legacy_wiki_pages(&snapshot)
        .expect("the mixed Wiki projection should ignore the approved PassSec cross-module links");

    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].revisions.len(), 1);
    assert_eq!(pages[0].revisions[0].body, "");
    assert_eq!(pages[0].revisions[0].author_id, "owner-id");
}

#[test]
fn rejects_log_relation_from_unapproved_source_tag_on_mixed_revision() {
    let mut snapshot = mixed_snapshot();
    snapshot
        .tags
        .insert(50, BTreeSet::from(["listitem".to_owned()]));
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 50,
        target_id: 30,
        relation: "log".to_owned(),
    });

    let error = extract_legacy_wiki_pages(&snapshot).expect_err(
        "only backupjob and PassSec-entry sources may use the mixed-record log exception",
    );

    assert!(error.contains("storage ID 30"));
    assert!(error.contains("relation"));
}

#[test]
fn ignores_backup_job_edges_on_non_mixed_wiki_revision() {
    let mut snapshot = mixed_snapshot();
    snapshot
        .tags
        .get_mut(&30)
        .expect("revision tags")
        .remove("passec-entry");
    snapshot
        .properties
        .get_mut(&30)
        .expect("revision properties")
        .remove("content");
    snapshot.relations.remove(&LegacyEntityStorageRelation {
        source_id: 40,
        target_id: 30,
        relation: "entry".to_owned(),
    });
    snapshot
        .tags
        .insert(50, BTreeSet::from(["backupjob".to_owned()]));
    snapshot
        .tags
        .insert(51, BTreeSet::from(["backupjob".to_owned()]));
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 30,
        target_id: 50,
        relation: "job".to_owned(),
    });
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 51,
        target_id: 30,
        relation: "log".to_owned(),
    });

    let pages = extract_legacy_wiki_pages(&snapshot)
        .expect("Wiki revisions may ignore the two Backup job edges");

    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].revisions.len(), 1);
}

#[test]
fn ignores_outgoing_log_relation_on_a_wiki_revision() {
    let mut snapshot = mixed_snapshot();
    snapshot
        .tags
        .get_mut(&30)
        .expect("revision tags")
        .remove("passec-entry");
    snapshot
        .properties
        .get_mut(&30)
        .expect("revision properties")
        .remove("content");
    snapshot.relations.remove(&LegacyEntityStorageRelation {
        source_id: 40,
        target_id: 30,
        relation: "entry".to_owned(),
    });
    snapshot
        .tags
        .insert(60, BTreeSet::from(["list".to_owned()]));
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 30,
        target_id: 60,
        relation: "log".to_owned(),
    });

    let pages = extract_legacy_wiki_pages(&snapshot)
        .expect("outgoing Wiki revision log relations are ignored");

    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].revisions.len(), 1);
}

#[test]
fn rejects_job_relation_to_unrelated_target_on_wiki_revision() {
    let mut snapshot = mixed_snapshot();
    snapshot
        .tags
        .get_mut(&30)
        .expect("revision tags")
        .remove("passec-entry");
    snapshot
        .properties
        .get_mut(&30)
        .expect("revision properties")
        .remove("content");
    snapshot.relations.remove(&LegacyEntityStorageRelation {
        source_id: 40,
        target_id: 30,
        relation: "entry".to_owned(),
    });
    snapshot
        .tags
        .insert(50, BTreeSet::from(["list".to_owned()]));
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 30,
        target_id: 50,
        relation: "job".to_owned(),
    });

    let error = extract_legacy_wiki_pages(&snapshot)
        .expect_err("job edges may be ignored only when their target is a Backup job");

    assert!(error.contains("storage ID 30"));
    assert!(error.contains("relation"));
}
