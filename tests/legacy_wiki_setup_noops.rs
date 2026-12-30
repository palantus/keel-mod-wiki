use std::collections::{BTreeMap, BTreeSet};

use bson::Bson;
use keel_core::{LegacyEntityStorageRelation, LegacyEntityStorageSnapshot};
use keel_mod_wiki::{LegacyWikiSetupNoopReport, inspect_legacy_wiki_setup_noops};

#[test]
fn counts_response_equivalent_empty_setup_records_without_importing_them() {
    let mut snapshot = LegacyEntityStorageSnapshot::default();
    snapshot
        .tags
        .insert(1, BTreeSet::from(["wikisetup".to_owned()]));
    snapshot
        .tags
        .insert(2, BTreeSet::from(["mywikisetup".to_owned()]));
    snapshot.tags.insert(3, BTreeSet::from(["user".to_owned()]));
    snapshot.properties.insert(
        3,
        BTreeMap::from([("id".to_owned(), Bson::String("reader".to_owned()))]),
    );
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 2,
        target_id: 3,
        relation: "user".to_owned(),
    });

    let report = inspect_legacy_wiki_setup_noops(&snapshot).unwrap();

    assert_eq!(
        report,
        LegacyWikiSetupNoopReport {
            global_setup_records: 1,
            user_setup_records: 1,
            ignored_enable_public_pages_properties: 0,
            ignored_access_properties: 0,
        }
    );
}

#[test]
fn ignores_enable_public_pages_on_global_setup() {
    let mut snapshot = LegacyEntityStorageSnapshot::default();
    snapshot
        .tags
        .insert(7, BTreeSet::from(["wikisetup".to_owned()]));
    snapshot.properties.insert(
        7,
        BTreeMap::from([("enablePublicPages".to_owned(), Bson::Int32(42))]),
    );

    let report = inspect_legacy_wiki_setup_noops(&snapshot)
        .expect("the unused global setup property is ignored");

    assert_eq!(report.global_setup_records, 1);
    assert_eq!(report.ignored_enable_public_pages_properties, 1);
}

#[test]
fn rejects_setup_records_with_unmapped_properties() {
    let mut snapshot = LegacyEntityStorageSnapshot::default();
    snapshot
        .tags
        .insert(1, BTreeSet::from(["wikisetup".to_owned()]));
    snapshot.properties.insert(
        1,
        BTreeMap::from([
            ("enablePublicPages".to_owned(), Bson::Int32(42)),
            ("title".to_owned(), Bson::String("Hidden state".to_owned())),
        ]),
    );

    let error = inspect_legacy_wiki_setup_noops(&snapshot)
        .expect_err("nonempty setup state must not be silently treated as a no-op");

    assert!(error.contains("storage ID 1"));
    assert!(error.contains("properties"));
}

#[test]
fn rejects_user_setup_records_without_their_user_relation() {
    let mut snapshot = LegacyEntityStorageSnapshot::default();
    snapshot
        .tags
        .insert(1, BTreeSet::from(["mywikisetup".to_owned()]));

    let error = inspect_legacy_wiki_setup_noops(&snapshot)
        .expect_err("user setup records must retain their exact user relation shape");

    assert!(error.contains("storage ID 1"));
    assert!(error.contains("relation"));
}

#[test]
fn ignores_enable_public_pages_on_user_setup_records() {
    let mut snapshot = LegacyEntityStorageSnapshot::default();
    snapshot
        .tags
        .insert(1, BTreeSet::from(["mywikisetup".to_owned()]));
    snapshot.tags.insert(2, BTreeSet::from(["user".to_owned()]));
    snapshot.properties.insert(
        1,
        BTreeMap::from([("enablePublicPages".to_owned(), Bson::Int32(42))]),
    );
    snapshot.properties.insert(
        2,
        BTreeMap::from([("id".to_owned(), Bson::String("reader".to_owned()))]),
    );
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 1,
        target_id: 2,
        relation: "user".to_owned(),
    });

    let report = inspect_legacy_wiki_setup_noops(&snapshot)
        .expect("the unused property is ignored on per-user setup too");

    assert_eq!(report.user_setup_records, 1);
    assert_eq!(report.ignored_enable_public_pages_properties, 1);
}

#[test]
fn ignores_access_on_user_setup_records() {
    let mut snapshot = LegacyEntityStorageSnapshot::default();
    snapshot
        .tags
        .insert(830, BTreeSet::from(["mywikisetup".to_owned()]));
    snapshot
        .tags
        .insert(831, BTreeSet::from(["user".to_owned()]));
    snapshot.properties.insert(
        830,
        BTreeMap::from([("access".to_owned(), Bson::Int32(42))]),
    );
    snapshot.properties.insert(
        831,
        BTreeMap::from([("id".to_owned(), Bson::String("reader".to_owned()))]),
    );
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 830,
        target_id: 831,
        relation: "user".to_owned(),
    });

    let report = inspect_legacy_wiki_setup_noops(&snapshot)
        .expect("the unused per-user setup access property is ignored");

    assert_eq!(report.user_setup_records, 1);
    assert_eq!(report.ignored_access_properties, 1);
}

#[test]
fn counts_both_approved_properties_on_user_setup_records() {
    let mut snapshot = LegacyEntityStorageSnapshot::default();
    snapshot
        .tags
        .insert(830, BTreeSet::from(["mywikisetup".to_owned()]));
    snapshot
        .tags
        .insert(831, BTreeSet::from(["user".to_owned()]));
    snapshot.properties.insert(
        830,
        BTreeMap::from([
            ("access".to_owned(), Bson::Int32(42)),
            ("enablePublicPages".to_owned(), Bson::Int32(42)),
        ]),
    );
    snapshot.properties.insert(
        831,
        BTreeMap::from([("id".to_owned(), Bson::String("reader".to_owned()))]),
    );
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 830,
        target_id: 831,
        relation: "user".to_owned(),
    });

    let report = inspect_legacy_wiki_setup_noops(&snapshot)
        .expect("both approved per-user setup properties are ignored");

    assert_eq!(report.user_setup_records, 1);
    assert_eq!(report.ignored_enable_public_pages_properties, 1);
    assert_eq!(report.ignored_access_properties, 1);
}

#[test]
fn rejects_access_on_global_setup_records() {
    let mut snapshot = LegacyEntityStorageSnapshot::default();
    snapshot
        .tags
        .insert(7, BTreeSet::from(["wikisetup".to_owned()]));
    snapshot
        .properties
        .insert(7, BTreeMap::from([("access".to_owned(), Bson::Int32(42))]));

    let error = inspect_legacy_wiki_setup_noops(&snapshot)
        .expect_err("access is ignored only for per-user setup records");

    assert!(error.contains("storage ID 7"));
    assert!(error.contains("properties"));
}

#[test]
fn rejects_other_properties_on_user_setup_with_enable_public_pages() {
    let mut snapshot = LegacyEntityStorageSnapshot::default();
    snapshot
        .tags
        .insert(1, BTreeSet::from(["mywikisetup".to_owned()]));
    snapshot.tags.insert(2, BTreeSet::from(["user".to_owned()]));
    snapshot.properties.insert(
        1,
        BTreeMap::from([
            ("access".to_owned(), Bson::Int32(42)),
            ("enablePublicPages".to_owned(), Bson::Int32(42)),
            ("title".to_owned(), Bson::String("Hidden state".to_owned())),
        ]),
    );
    snapshot.properties.insert(
        2,
        BTreeMap::from([("id".to_owned(), Bson::String("reader".to_owned()))]),
    );
    snapshot.relations.insert(LegacyEntityStorageRelation {
        source_id: 1,
        target_id: 2,
        relation: "user".to_owned(),
    });

    let error = inspect_legacy_wiki_setup_noops(&snapshot)
        .expect_err("other per-user setup properties remain unsupported");

    assert!(error.contains("storage ID 1"));
    assert!(error.contains("properties"));
}
