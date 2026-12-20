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
        }
    );
}

#[test]
fn rejects_setup_records_with_unmapped_properties() {
    let mut snapshot = LegacyEntityStorageSnapshot::default();
    snapshot
        .tags
        .insert(1, BTreeSet::from(["wikisetup".to_owned()]));
    snapshot.properties.insert(
        1,
        BTreeMap::from([("title".to_owned(), Bson::String("Hidden state".to_owned()))]),
    );

    let error = inspect_legacy_wiki_setup_noops(&snapshot)
        .expect_err("nonempty setup state must not be silently treated as a no-op");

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

    assert!(error.contains("relation"));
}
