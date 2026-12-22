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
    pub linked_image_hashes: Vec<String>,
    pub revisions: Vec<LegacyWikiRevisionSnapshot>,
    pub owner_id: String,
    pub author_id: String,
    pub read_access: String,
    pub write_access: String,
    pub created: String,
    pub modified: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyWikiRevisionSnapshot {
    pub title: String,
    pub body: String,
    pub tags: Vec<String>,
    pub author_id: String,
    pub read_access: String,
    pub write_access: String,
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
    let revision_ids = snapshot
        .tags
        .iter()
        .filter_map(|(storage_id, tags)| {
            (tags.contains("wiki") && tags.contains("revision")).then_some(*storage_id)
        })
        .collect::<BTreeSet<_>>();
    let mut handled_revision_ids = BTreeSet::new();

    for (storage_id, source_tags) in &snapshot.tags {
        if !source_tags.contains("wiki") || source_tags.contains("revision") {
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

        if snapshot
            .relations
            .iter()
            .any(|relation| relation.target_id == *storage_id)
        {
            return Err(invalid(*storage_id, "relation"));
        }
        let mut linked_image_hashes = BTreeSet::new();
        let mut revision_targets = Vec::new();
        for relation in snapshot
            .relations
            .iter()
            .filter(|relation| relation.source_id == *storage_id)
        {
            match relation.relation.as_str() {
                "owner" | "author" => {}
                "image" => {
                    if relation.target_id == *storage_id
                        || !snapshot
                            .tags
                            .get(&relation.target_id)
                            .is_some_and(|tags| tags.contains("wiki-image"))
                        || !snapshot.blobs.contains(&relation.target_id)
                    {
                        return Err(invalid(*storage_id, "image"));
                    }
                    let image_hash = snapshot
                        .properties
                        .get(&relation.target_id)
                        .and_then(|properties| properties.get("hash"))
                        .and_then(Bson::as_str)
                        .filter(|hash| {
                            !hash.is_empty()
                                && hash.bytes().all(|byte| byte.is_ascii_alphanumeric())
                        })
                        .ok_or_else(|| invalid(*storage_id, "image"))?;
                    linked_image_hashes.insert(image_hash.to_owned());
                }
                "revision" if revision_ids.contains(&relation.target_id) => {
                    if relation.target_id == *storage_id
                        || !revision_targets.contains(&relation.target_id)
                    {
                        revision_targets.push(relation.target_id);
                    } else {
                        return Err(invalid(*storage_id, "revision"));
                    }
                }
                _ => return Err(invalid(*storage_id, "relation")),
            }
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

        let mut revisions = Vec::with_capacity(revision_targets.len());
        for revision_storage_id in revision_targets {
            let (revision, revision_image_hashes) =
                extract_legacy_wiki_revision(snapshot, *storage_id, revision_storage_id, id)?;
            linked_image_hashes.extend(revision_image_hashes);
            revisions.push(revision);
            handled_revision_ids.insert(revision_storage_id);
        }
        revisions.sort_by(|left, right| left.modified.cmp(&right.modified));
        let body = string_property(snapshot, *storage_id, "body")?.to_owned();
        if legacy_image_references(&body)
            .iter()
            .any(|hash| !linked_image_hashes.contains(*hash))
            || revisions.iter().any(|revision| {
                legacy_image_references(&revision.body)
                    .iter()
                    .any(|hash| !linked_image_hashes.contains(*hash))
            })
        {
            return Err(invalid(*storage_id, "image"));
        }
        documents.push(LegacyWikiDocumentSnapshot {
            id: id.to_owned(),
            title: string_property(snapshot, *storage_id, "title")?.to_owned(),
            body,
            tags,
            linked_image_hashes: linked_image_hashes.into_iter().collect(),
            revisions,
            owner_id: related_user_id(snapshot, *storage_id, "owner")?,
            author_id: related_user_id(snapshot, *storage_id, "author")?,
            read_access: read_access.to_owned(),
            write_access: write_access.to_owned(),
            created,
            modified,
        });
    }

    if handled_revision_ids != revision_ids {
        let storage_id = revision_ids
            .difference(&handled_revision_ids)
            .next()
            .copied()
            .unwrap_or_default();
        return Err(invalid(storage_id, "revision"));
    }

    Ok(documents)
}

fn extract_legacy_wiki_revision(
    snapshot: &LegacyEntityStorageSnapshot,
    page_storage_id: u64,
    revision_storage_id: u64,
    page_id: &str,
) -> Result<(LegacyWikiRevisionSnapshot, BTreeSet<String>), String> {
    if snapshot
        .history
        .get(&revision_storage_id)
        .is_some_and(|entries| !entries.is_empty())
    {
        return Err(invalid(revision_storage_id, "history"));
    }
    let properties = snapshot
        .properties
        .get(&revision_storage_id)
        .ok_or_else(|| invalid(revision_storage_id, "properties"))?;
    if let Some(property) = properties
        .keys()
        .find(|property| !ALLOWED_PROPERTIES.contains(&property.as_str()))
    {
        return Err(invalid(revision_storage_id, property));
    }
    if properties
        .get("html")
        .is_some_and(|value| !matches!(value, Bson::String(_)))
    {
        return Err(invalid(revision_storage_id, "html"));
    }
    let tags = snapshot
        .tags
        .get(&revision_storage_id)
        .ok_or_else(|| invalid(revision_storage_id, "tag"))?;
    if !tags.contains("wiki") || !tags.contains("revision") {
        return Err(invalid(revision_storage_id, "tag"));
    }
    let mut user_tags = Vec::new();
    for tag in tags {
        if tag == "wiki" || tag == "revision" {
            continue;
        }
        let Some(tag) = tag.strip_prefix("user-") else {
            return Err(invalid(revision_storage_id, "tag"));
        };
        if tag.is_empty() {
            return Err(invalid(revision_storage_id, "tag"));
        }
        user_tags.push(tag.to_owned());
    }

    let incoming = snapshot
        .relations
        .iter()
        .filter(|relation| relation.target_id == revision_storage_id)
        .collect::<Vec<_>>();
    if incoming.len() != 1
        || incoming[0].source_id != page_storage_id
        || incoming[0].relation != "revision"
    {
        return Err(invalid(revision_storage_id, "relation"));
    }
    let mut image_hashes = BTreeSet::new();
    for relation in snapshot
        .relations
        .iter()
        .filter(|relation| relation.source_id == revision_storage_id)
    {
        match relation.relation.as_str() {
            "owner" | "author" => {}
            "image" => {
                if relation.target_id == revision_storage_id
                    || !snapshot
                        .tags
                        .get(&relation.target_id)
                        .is_some_and(|tags| tags.contains("wiki-image"))
                    || !snapshot.blobs.contains(&relation.target_id)
                {
                    return Err(invalid(revision_storage_id, "image"));
                }
                let hash = snapshot
                    .properties
                    .get(&relation.target_id)
                    .and_then(|properties| properties.get("hash"))
                    .and_then(Bson::as_str)
                    .filter(|hash| {
                        !hash.is_empty() && hash.bytes().all(|byte| byte.is_ascii_alphanumeric())
                    })
                    .ok_or_else(|| invalid(revision_storage_id, "image"))?;
                image_hashes.insert(hash.to_owned());
            }
            _ => return Err(invalid(revision_storage_id, "relation")),
        }
    }
    if string_property(snapshot, revision_storage_id, "id")? != page_id {
        return Err(invalid(revision_storage_id, "id"));
    }
    let (read_access, write_access) = match string_property(snapshot, revision_storage_id, "acl")? {
        "r:private;w:private" => ("private", "private"),
        "r:shared;w:shared" => ("shared", "shared"),
        _ => return Err(invalid(revision_storage_id, "acl")),
    };
    let created = string_property(snapshot, revision_storage_id, "created")?.to_owned();
    let modified = match properties.get("modified") {
        Some(Bson::String(value)) => value.clone(),
        Some(_) => return Err(invalid(revision_storage_id, "modified")),
        None => created,
    };
    let _ = related_user_id(snapshot, revision_storage_id, "owner")?;
    let author_id = related_user_id(snapshot, revision_storage_id, "author")?;
    user_tags.sort();
    Ok((
        LegacyWikiRevisionSnapshot {
            title: string_property(snapshot, revision_storage_id, "title")?.to_owned(),
            body: string_property(snapshot, revision_storage_id, "body")?.to_owned(),
            tags: user_tags,
            author_id,
            read_access: read_access.to_owned(),
            write_access: write_access.to_owned(),
            modified,
        },
        image_hashes,
    ))
}

fn legacy_image_references(body: &str) -> BTreeSet<&str> {
    let mut references = BTreeSet::new();
    let mut remaining = body;
    while let Some(position) = remaining.find("/img/") {
        remaining = &remaining[position + "/img/".len()..];
        let length = remaining
            .bytes()
            .take_while(u8::is_ascii_alphanumeric)
            .count();
        if length > 0 {
            references.insert(&remaining[..length]);
            remaining = &remaining[length..];
        }
    }
    references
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
