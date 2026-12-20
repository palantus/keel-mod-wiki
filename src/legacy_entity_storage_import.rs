use std::collections::BTreeSet;

use bson::Bson;
use keel_core::{LegacyEntityStorageRelation, LegacyEntityStorageSnapshot};

mod db;
pub use db::{
    LegacyWikiDocumentImportError, LegacyWikiDocumentImportReport, import_legacy_wiki_pages,
    validate_legacy_wiki_pages,
};

const ALLOWED_PROPERTIES: &[&str] = &["acl", "body", "created", "html", "id", "modified", "title"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyWikiDocumentSnapshot {
    pub id: String,
    pub title: String,
    pub body: String,
    pub tags: Vec<String>,
    pub owner_id: String,
    pub author_id: String,
    pub read_access: String,
    pub write_access: String,
    pub created: String,
    pub modified: String,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LegacyWikiSetupNoopReport {
    pub global_setup_records: usize,
    pub user_setup_records: usize,
}

/// Count only Wiki setup records whose state has no API-visible payload.
///
/// The legacy setup models serialize to empty objects and ignore PATCH bodies.
/// Their tag-only/global or single-user-relation shapes are therefore reported
/// as response-equivalent no-ops, not imported database rows.
pub fn inspect_legacy_wiki_setup_noops(
    snapshot: &LegacyEntityStorageSnapshot,
) -> Result<LegacyWikiSetupNoopReport, String> {
    let mut report = LegacyWikiSetupNoopReport::default();
    let mut user_setup_ids = BTreeSet::new();

    for (storage_id, tags) in &snapshot.tags {
        let is_global_setup = tags.contains("wikisetup");
        let is_user_setup = tags.contains("mywikisetup");
        if !is_global_setup && !is_user_setup {
            continue;
        }
        if is_global_setup == is_user_setup || tags.len() != 1 {
            return Err(invalid_setup(*storage_id, "tag"));
        }
        if snapshot
            .properties
            .get(storage_id)
            .is_some_and(|properties| !properties.is_empty())
        {
            return Err(invalid_setup(*storage_id, "properties"));
        }
        if snapshot
            .history
            .get(storage_id)
            .is_some_and(|entries| !entries.is_empty())
        {
            return Err(invalid_setup(*storage_id, "history"));
        }
        if snapshot.blobs.contains(storage_id) {
            return Err(invalid_setup(*storage_id, "blob"));
        }

        let incoming = snapshot
            .relations
            .iter()
            .filter(|relation| relation.target_id == *storage_id)
            .collect::<Vec<&LegacyEntityStorageRelation>>();
        let outgoing = snapshot
            .relations
            .iter()
            .filter(|relation| relation.source_id == *storage_id)
            .collect::<Vec<&LegacyEntityStorageRelation>>();

        if is_global_setup {
            if !incoming.is_empty() || !outgoing.is_empty() {
                return Err(invalid_setup(*storage_id, "relation"));
            }
            report.global_setup_records += 1;
            if report.global_setup_records > 1 {
                return Err(invalid_setup(*storage_id, "duplicate global setup"));
            }
            continue;
        }

        if !incoming.is_empty() || outgoing.len() != 1 {
            return Err(invalid_setup(*storage_id, "relation"));
        }
        let relation = outgoing[0];
        if relation.relation != "user"
            || !snapshot
                .tags
                .get(&relation.target_id)
                .is_some_and(|user_tags| user_tags.contains("user"))
        {
            return Err(invalid_setup(*storage_id, "relation"));
        }
        let user_id = snapshot
            .properties
            .get(&relation.target_id)
            .and_then(|properties| properties.get("id"))
            .and_then(Bson::as_str)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| invalid_setup(*storage_id, "relation"))?;
        if !user_setup_ids.insert(user_id.to_owned()) {
            return Err(invalid_setup(*storage_id, "duplicate user setup"));
        }
        report.user_setup_records += 1;
    }

    Ok(report)
}

fn invalid_setup(storage_id: u64, field: &str) -> String {
    format!("legacy Wiki setup record {storage_id} has invalid {field}")
}

/// Extract simple legacy Wiki page shapes supported by the importer.
///
/// This deliberately keeps the legacy Markdown body and does not import the
/// derived legacy HTML. Unsupported properties, tags, relations, and ACLs fail
/// closed rather than being silently discarded.
pub fn extract_legacy_wiki_pages(
    snapshot: &LegacyEntityStorageSnapshot,
) -> Result<Vec<LegacyWikiDocumentSnapshot>, String> {
    let mut documents = Vec::new();
    let mut page_ids = BTreeSet::new();

    for (storage_id, source_tags) in &snapshot.tags {
        if !source_tags.contains("wiki") {
            continue;
        }

        if snapshot
            .history
            .get(storage_id)
            .is_some_and(|entries| !entries.is_empty())
        {
            return Err(invalid(*storage_id, "history"));
        }

        let properties = snapshot
            .properties
            .get(storage_id)
            .ok_or_else(|| invalid(*storage_id, "properties"))?;
        if let Some(property) = properties
            .keys()
            .find(|property| !ALLOWED_PROPERTIES.contains(&property.as_str()))
        {
            return Err(invalid(*storage_id, property));
        }
        if properties
            .get("html")
            .is_some_and(|value| !matches!(value, Bson::String(_)))
        {
            return Err(invalid(*storage_id, "html"));
        }

        for source_tag in source_tags {
            if source_tag == "wiki" {
                continue;
            }
            let Some(tag) = source_tag.strip_prefix("user-") else {
                return Err(invalid(*storage_id, "tag"));
            };
            if tag.is_empty() {
                return Err(invalid(*storage_id, "tag"));
            }
        }

        if snapshot.relations.iter().any(|relation| {
            relation.target_id == *storage_id
                || (relation.source_id == *storage_id
                    && relation.relation != "owner"
                    && relation.relation != "author")
        }) {
            return Err(invalid(*storage_id, "relation"));
        }

        let id = string_property(snapshot, *storage_id, "id")?;
        if id.is_empty()
            || id.len() > 255
            || crate::api::normalize_page_id(id).as_str() != id
            || !page_ids.insert(id.to_owned())
        {
            return Err(invalid(*storage_id, "id"));
        }

        let acl = string_property(snapshot, *storage_id, "acl")?;
        let (read_access, write_access) = match acl {
            "r:private;w:private" => ("private", "private"),
            "r:shared;w:shared" => ("shared", "shared"),
            _ => return Err(invalid(*storage_id, "acl")),
        };

        let mut tags = source_tags
            .iter()
            .filter_map(|tag| tag.strip_prefix("user-"))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        tags.sort();
        let created = string_property(snapshot, *storage_id, "created")?.to_owned();
        let modified = match properties.get("modified") {
            Some(Bson::String(value)) => value.clone(),
            Some(_) => return Err(invalid(*storage_id, "modified")),
            // Legacy Page.initNew writes `created`; later page edits write
            // `modified`. A missing value therefore maps to the creation time.
            None => created.clone(),
        };

        documents.push(LegacyWikiDocumentSnapshot {
            id: id.to_owned(),
            title: string_property(snapshot, *storage_id, "title")?.to_owned(),
            body: string_property(snapshot, *storage_id, "body")?.to_owned(),
            tags,
            owner_id: related_user_id(snapshot, *storage_id, "owner")?,
            author_id: related_user_id(snapshot, *storage_id, "author")?,
            read_access: read_access.to_owned(),
            write_access: write_access.to_owned(),
            created,
            modified,
        });
    }

    Ok(documents)
}

fn related_user_id(
    snapshot: &LegacyEntityStorageSnapshot,
    source_id: u64,
    relation_name: &str,
) -> Result<String, String> {
    let target_ids = snapshot
        .relations
        .iter()
        .filter(|relation| relation.source_id == source_id && relation.relation == relation_name)
        .map(|relation| relation.target_id)
        .collect::<Vec<_>>();
    if target_ids.len() != 1 {
        return Err(invalid(source_id, relation_name));
    }

    let target_id = target_ids[0];
    if !snapshot
        .tags
        .get(&target_id)
        .is_some_and(|tags| tags.contains("user"))
    {
        return Err(invalid(source_id, relation_name));
    }

    let id = string_property(snapshot, target_id, "id")?;
    if id.is_empty() {
        return Err(invalid(source_id, relation_name));
    }
    Ok(id.to_owned())
}

fn string_property<'a>(
    snapshot: &'a LegacyEntityStorageSnapshot,
    storage_id: u64,
    property: &str,
) -> Result<&'a str, String> {
    snapshot
        .properties
        .get(&storage_id)
        .and_then(|properties| properties.get(property))
        .and_then(Bson::as_str)
        .ok_or_else(|| invalid(storage_id, property))
}

fn invalid(storage_id: u64, field: &str) -> String {
    format!("legacy Wiki page {storage_id} has invalid {field}")
}
