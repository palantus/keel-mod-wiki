use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

use crate::tags::canonicalize_user_tag;
use bson::Bson;
use keel_core::{
    AccessMode, LegacyEntityStorageRelation, LegacyEntityStorageSnapshot, ObjectAclRule,
    parse_legacy_object_acl,
};
use keel_mod_files::FileRef;

mod acl_defaults;
mod db;
pub use acl_defaults::{
    LegacyWikiAclDefaultImportError, LegacyWikiAclDefaultImportReport,
    import_legacy_wiki_acl_defaults,
};
pub use db::{
    LegacyWikiDocumentImportError, LegacyWikiDocumentImportReport, LegacyWikiImageImportReport,
    import_legacy_wiki_image_files, import_legacy_wiki_pages, import_legacy_wiki_pages_with_images,
    validate_legacy_wiki_pages, validate_legacy_wiki_pages_with_images,
};

// Legacy permission selectors were normalized into `acl`; the old `access`
// request/property value is not part of the migrated page or revision state.
const ALLOWED_PROPERTIES: &[&str] = &[
    "access", "acl", "body", "created", "html", "id", "modified", "title",
];
const DEFAULT_WIKI_ACL: &str = "r:shared;w:shared";

#[derive(Clone, PartialEq, Eq)]
pub struct LegacyWikiDocumentSnapshot {
    pub id: String,
    pub title: String,
    pub body: String,
    pub tags: Vec<String>,
    pub linked_image_hashes: Vec<String>,
    pub linked_image_storage_ids: Vec<u64>,
    pub revisions: Vec<LegacyWikiRevisionSnapshot>,
    pub owner_id: String,
    pub author_id: String,
    pub acl_rules: Vec<ObjectAclRule>,
    pub read_access: String,
    pub write_access: String,
    pub created: String,
    pub modified: String,
}

impl fmt::Debug for LegacyWikiDocumentSnapshot {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LegacyWikiDocumentSnapshot")
            .field("tag_count", &self.tags.len())
            .field("linked_image_count", &self.linked_image_hashes.len())
            .field("revision_count", &self.revisions.len())
            .field("acl_rule_count", &self.acl_rules.len())
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct LegacyWikiRevisionSnapshot {
    pub title: String,
    pub body: String,
    pub tags: Vec<String>,
    pub author_id: String,
    pub acl_rules: Vec<ObjectAclRule>,
    pub read_access: String,
    pub write_access: String,
    pub modified: String,
}

impl fmt::Debug for LegacyWikiRevisionSnapshot {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LegacyWikiRevisionSnapshot")
            .field("tag_count", &self.tags.len())
            .field("acl_rule_count", &self.acl_rules.len())
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct LegacyWikiImageSnapshot {
    pub storage_id: u64,
    pub hash: String,
    pub name: String,
    pub mime_type: String,
    pub size_bytes: i64,
    pub owner_id: String,
    pub created: String,
    pub has_blob_payload: bool,
}

impl fmt::Debug for LegacyWikiImageSnapshot {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LegacyWikiImageSnapshot")
            .field("has_blob_payload", &self.has_blob_payload)
            .finish()
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LegacyWikiSetupNoopReport {
    pub global_setup_records: usize,
    pub user_setup_records: usize,
    pub ignored_enable_public_pages_properties: usize,
    pub ignored_access_properties: usize,
}

/// Count only Wiki setup records whose state has no API-visible payload.
///
/// The legacy setup models serialize to empty objects and ignore PATCH bodies.
/// The unused `enablePublicPages` property is ignored and counted on global
/// and per-user setup records, and `access` is ignored only on per-user setup
/// records. Other persisted properties remain unsupported. Their tag-only/
/// global or single-user-relation shapes are reported as response-equivalent
/// no-ops, not imported database rows.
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
        let properties = snapshot.properties.get(storage_id);
        if properties.is_some_and(|properties| {
            properties.keys().any(|property| match property.as_str() {
                "enablePublicPages" => false,
                "access" => !is_user_setup,
                _ => true,
            })
        }) {
            return Err(invalid_setup(*storage_id, "properties"));
        }
        if properties.is_some_and(|properties| properties.contains_key("enablePublicPages")) {
            report.ignored_enable_public_pages_properties += 1;
        }
        if is_user_setup && properties.is_some_and(|properties| properties.contains_key("access")) {
            report.ignored_access_properties += 1;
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
    format!("legacy Wiki setup storage ID {storage_id} has invalid {field}")
}

/// Extract simple legacy Wiki page shapes supported by the importer.
///
/// This deliberately keeps the legacy Markdown body and does not import the
/// derived legacy HTML. Unsupported properties, tags, relations, and ACLs fail
/// closed rather than being silently discarded. The explicit `legacy` marker
/// is source metadata and is ignored for pages and revisions.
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
            // Legacy Page.toObj() does not consume this page timestamp.
            .find(|property| {
                !ALLOWED_PROPERTIES.contains(&property.as_str()) && property.as_str() != "timestamp"
            })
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
            if source_tag == "wiki" || source_tag == "legacy" || source_tag == "user-" {
                continue;
            }
            let Some(tag) = source_tag.strip_prefix("user-") else {
                return Err(invalid(*storage_id, "tag"));
            };
            if canonicalize_user_tag(tag).is_none() {
                return Err(invalid(*storage_id, "tag"));
            }
        }

        if snapshot.relations.iter().any(|relation| {
            relation.target_id == *storage_id
                && !(relation.relation == "log"
                    && snapshot
                        .tags
                        .get(&relation.source_id)
                        .is_some_and(|tags| tags.contains("backupjob")))
        }) {
            return Err(invalid(*storage_id, "relation"));
        }
        let mut linked_image_hashes = BTreeSet::new();
        let mut linked_image_storage_ids = BTreeSet::new();
        let mut revision_targets = Vec::new();
        for relation in snapshot
            .relations
            .iter()
            .filter(|relation| relation.source_id == *storage_id)
        {
            match relation.relation.as_str() {
                "owner" | "author" => {}
                "log" => {}
                "job"
                    if snapshot
                        .tags
                        .get(&relation.target_id)
                        .is_some_and(|tags| tags.contains("backupjob")) => {}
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
                    linked_image_storage_ids.insert(relation.target_id);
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

        let acl = match properties.get("acl") {
            None => "",
            Some(Bson::String(acl)) => acl,
            Some(_) => return Err(invalid(*storage_id, "acl")),
        };
        let acl_rules = parse_acl_rules(*storage_id, acl)?;
        let read_access = access_for_right(&acl_rules, "r");
        let write_access = access_for_right(&acl_rules, "w");

        let mut tags = source_tags
            .iter()
            .filter_map(|tag| tag.strip_prefix("user-").filter(|tag| !tag.is_empty()))
            .map(|tag| canonicalize_user_tag(tag).ok_or_else(|| invalid(*storage_id, "tag")))
            .collect::<Result<Vec<_>, _>>()?;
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
            let (revision, revision_image_hashes, revision_image_storage_ids) =
                extract_legacy_wiki_revision(snapshot, *storage_id, revision_storage_id, id)?;
            linked_image_hashes.extend(revision_image_hashes);
            linked_image_storage_ids.extend(revision_image_storage_ids);
            revisions.push(revision);
            handled_revision_ids.insert(revision_storage_id);
        }
        revisions.sort_by(|left, right| left.modified.cmp(&right.modified));
        let body = body_property(snapshot, *storage_id)?.to_owned();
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
        let owner_id = page_owner_id(snapshot, *storage_id)?;
        let author_id =
            related_user_id_or_default(snapshot, *storage_id, "author", Some(&owner_id))?;
        documents.push(LegacyWikiDocumentSnapshot {
            id: id.to_owned(),
            title: title_property_or_id(snapshot, *storage_id, id)?,
            body,
            tags,
            linked_image_hashes: linked_image_hashes.into_iter().collect(),
            linked_image_storage_ids: linked_image_storage_ids.into_iter().collect(),
            revisions,
            owner_id,
            author_id,
            acl_rules,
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

/// Extract and validate legacy images referenced by supported pages.
/// Legacy image entities have no owner relation, so Files ownership comes from
/// their referencing page; cross-owner references are rejected as ambiguous.
/// Share-key values are intentionally neither returned nor persisted.
pub fn extract_legacy_wiki_images(
    snapshot: &LegacyEntityStorageSnapshot,
    documents: &[LegacyWikiDocumentSnapshot],
) -> Result<Vec<LegacyWikiImageSnapshot>, String> {
    const IMAGE_PROPERTIES: &[&str] = &["hash", "mime", "name", "shareKey", "size", "timestamp"];

    let mut owners_by_image = BTreeMap::<u64, String>::new();
    for document in documents {
        for storage_id in &document.linked_image_storage_ids {
            if owners_by_image
                .insert(*storage_id, document.owner_id.clone())
                .is_some_and(|owner_id| owner_id != document.owner_id)
            {
                return Err(invalid(*storage_id, "image owner mapping"));
            }
        }
    }
    let image_ids = snapshot
        .tags
        .iter()
        .filter_map(|(storage_id, tags)| tags.contains("wiki-image").then_some(*storage_id))
        .collect::<BTreeSet<_>>();
    let referenced_ids = owners_by_image.keys().copied().collect::<BTreeSet<_>>();
    if image_ids != referenced_ids {
        let storage_id = image_ids
            .symmetric_difference(&referenced_ids)
            .next()
            .copied()
            .unwrap_or_default();
        return Err(invalid(storage_id, "image relation"));
    }

    let mut hashes = BTreeSet::new();
    let mut images = Vec::with_capacity(image_ids.len());
    for storage_id in image_ids {
        if snapshot
            .history
            .get(&storage_id)
            .is_some_and(|entries| !entries.is_empty())
            || !snapshot.blobs.contains(&storage_id)
        {
            return Err(invalid(storage_id, "image payload"));
        }
        if snapshot
            .relations
            .iter()
            .any(|relation| relation.source_id == storage_id)
            || snapshot
                .relations
                .iter()
                .any(|relation| relation.target_id == storage_id && relation.relation != "image")
        {
            return Err(invalid(storage_id, "image relation"));
        }
        let properties = snapshot
            .properties
            .get(&storage_id)
            .ok_or_else(|| invalid(storage_id, "image properties"))?;
        if properties
            .keys()
            .any(|property| !IMAGE_PROPERTIES.contains(&property.as_str()))
            || properties
                .get("shareKey")
                .is_some_and(|value| !matches!(value, Bson::String(_)))
        {
            return Err(invalid(storage_id, "image properties"));
        }
        let hash = properties
            .get("hash")
            .and_then(Bson::as_str)
            .filter(|value| {
                !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_alphanumeric())
            })
            .ok_or_else(|| invalid(storage_id, "image hash"))?
            .to_owned();
        if !hashes.insert(hash.clone()) {
            return Err(invalid(storage_id, "duplicate image hash"));
        }
        let name = properties
            .get("name")
            .and_then(Bson::as_str)
            .filter(|value| {
                !value.trim().is_empty()
                    && value.len() <= 9999
                    && !value.chars().any(|character| {
                        character.is_control() || matches!(character, '/' | '\\' | '#')
                    })
            })
            .ok_or_else(|| invalid(storage_id, "image name"))?
            .to_owned();
        let mime_type = properties
            .get("mime")
            .and_then(Bson::as_str)
            .filter(|value| {
                value.to_ascii_lowercase().starts_with("image/")
                    && value.len() <= 255
                    && !value.chars().any(char::is_control)
            })
            .ok_or_else(|| invalid(storage_id, "image mime"))?
            .to_owned();
        let size_bytes = match properties.get("size") {
            Some(Bson::Int32(value)) if *value >= 0 => i64::from(*value),
            Some(Bson::Int64(value)) if *value >= 0 => *value,
            Some(Bson::Double(value))
                if value.is_finite()
                    && *value >= 0.0
                    && value.fract() == 0.0
                    && *value < i64::MAX as f64 =>
            {
                *value as i64
            }
            _ => return Err(invalid(storage_id, "image size")),
        };
        if size_bytes > 1_073_741_824 {
            return Err(invalid(storage_id, "image size"));
        }
        let created = properties
            .get("timestamp")
            .and_then(Bson::as_str)
            .ok_or_else(|| invalid(storage_id, "image timestamp"))?
            .to_owned();
        images.push(LegacyWikiImageSnapshot {
            storage_id,
            hash,
            name,
            mime_type,
            size_bytes,
            owner_id: owners_by_image
                .get(&storage_id)
                .cloned()
                .ok_or_else(|| invalid(storage_id, "image owner"))?,
            created,
            has_blob_payload: true,
        });
    }
    Ok(images)
}

/// Convert supported legacy `/img/<hash>` Markdown destinations to opaque Keel image routes.
pub fn rewrite_legacy_wiki_image_references(
    body: &str,
    image_refs: &BTreeMap<String, FileRef>,
) -> Result<String, String> {
    let mut output = String::with_capacity(body.len());
    let mut copied_until = 0;
    for (url_range, hash) in legacy_image_url_ranges(body) {
        let file_ref = image_refs
            .get(hash)
            .ok_or_else(|| "legacy Wiki image reference has no imported file".to_owned())?;
        output.push_str(&body[copied_until..url_range.start]);
        output.push_str("/api/wiki/image/");
        output.push_str(file_ref.as_str());
        copied_until = url_range.end;
    }
    output.push_str(&body[copied_until..]);
    Ok(output)
}

fn extract_legacy_wiki_revision(
    snapshot: &LegacyEntityStorageSnapshot,
    page_storage_id: u64,
    revision_storage_id: u64,
    page_id: &str,
) -> Result<(LegacyWikiRevisionSnapshot, BTreeSet<String>, BTreeSet<u64>), String> {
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
    let tags = snapshot
        .tags
        .get(&revision_storage_id)
        .ok_or_else(|| invalid(revision_storage_id, "tag"))?;
    if !tags.contains("wiki") || !tags.contains("revision") {
        return Err(invalid(revision_storage_id, "tag"));
    }
    let is_mixed_passec_revision = tags.contains("passec-entry");
    let has_legacy_logentry_text = properties.contains_key("text");
    if let Some(property) = properties.keys().find(|property| {
        !ALLOWED_PROPERTIES.contains(&property.as_str())
            && property.as_str() != "text"
            && !(has_legacy_logentry_text && property.as_str() == "timestamp")
            && !(is_mixed_passec_revision && matches!(property.as_str(), "content" | "timestamp"))
    }) {
        return Err(invalid(revision_storage_id, property));
    }
    if properties
        .get("html")
        .is_some_and(|value| !matches!(value, Bson::String(_)))
    {
        return Err(invalid(revision_storage_id, "html"));
    }
    let mut user_tags = Vec::new();
    for tag in tags {
        if tag == "wiki"
            || tag == "revision"
            || tag == "legacy"
            || tag == "user-"
            || (is_mixed_passec_revision && tag == "passec-entry")
        {
            continue;
        }
        let Some(tag) = tag.strip_prefix("user-") else {
            return Err(invalid(revision_storage_id, "tag"));
        };
        if tag.is_empty() {
            continue;
        }
        user_tags
            .push(canonicalize_user_tag(tag).ok_or_else(|| invalid(revision_storage_id, "tag"))?);
    }

    let incoming = snapshot
        .relations
        .iter()
        .filter(|relation| relation.target_id == revision_storage_id)
        .collect::<Vec<_>>();
    let expected_page_parent_count = incoming
        .iter()
        .filter(|relation| relation.source_id == page_storage_id && relation.relation == "revision")
        .count();
    if expected_page_parent_count != 1
        || incoming.iter().any(|relation| {
            let is_expected_page_parent =
                relation.source_id == page_storage_id && relation.relation == "revision";
            !is_expected_page_parent
                && !(relation.relation == "revision"
                    && relation.source_id != revision_storage_id
                    && snapshot
                        .tags
                        .get(&relation.source_id)
                        .is_some_and(|tags| tags.contains("wiki") && tags.contains("revision"))
                    && has_matching_page_parent(snapshot, relation.source_id, page_id))
                && !(is_mixed_passec_revision
                    && relation.relation == "entry"
                    && snapshot
                        .tags
                        .get(&relation.source_id)
                        .is_some_and(|tags| tags.contains("passec-bucket")))
                && !(is_mixed_passec_revision
                    && relation.relation == "log"
                    && snapshot.tags.get(&relation.source_id).is_some_and(|tags| {
                        tags.contains("backupjob") || tags.contains("passec-entry")
                    }))
                && !(relation.relation == "log"
                    && snapshot
                        .tags
                        .get(&relation.source_id)
                        .is_some_and(|tags| tags.contains("backupjob")))
        })
    {
        return Err(invalid(revision_storage_id, "relation"));
    }
    let mut image_hashes = BTreeSet::new();
    let mut image_storage_ids = BTreeSet::new();
    for relation in snapshot
        .relations
        .iter()
        .filter(|relation| relation.source_id == revision_storage_id)
    {
        match relation.relation.as_str() {
            "owner" | "author" => {}
            "log" => {}
            "job"
                if snapshot
                    .tags
                    .get(&relation.target_id)
                    .is_some_and(|tags| tags.contains("backupjob")) => {}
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
                image_storage_ids.insert(relation.target_id);
            }
            "revision"
                if relation.target_id != revision_storage_id
                    && snapshot
                        .tags
                        .get(&relation.target_id)
                        .is_some_and(|tags| tags.contains("wiki") && tags.contains("revision"))
                    && has_matching_page_parent(snapshot, relation.target_id, page_id) => {}
            _ => return Err(invalid(revision_storage_id, "relation")),
        }
    }
    if string_property(snapshot, revision_storage_id, "id")? != page_id {
        return Err(invalid(revision_storage_id, "id"));
    }
    let acl = match properties.get("acl") {
        None => "",
        Some(Bson::String(acl)) => acl,
        Some(_) => return Err(invalid(revision_storage_id, "acl")),
    };
    let acl_rules = parse_acl_rules(revision_storage_id, acl)?;
    let read_access = access_for_right(&acl_rules, "r");
    let write_access = access_for_right(&acl_rules, "w");
    let created = string_property(snapshot, revision_storage_id, "created")?.to_owned();
    let modified = match properties.get("modified") {
        Some(Bson::String(value)) => value.clone(),
        Some(_) => return Err(invalid(revision_storage_id, "modified")),
        None => created,
    };
    let has_owner_relation = snapshot
        .relations
        .iter()
        .any(|relation| relation.source_id == revision_storage_id && relation.relation == "owner");
    let owner_id =
        if has_owner_relation {
            related_user_id(snapshot, revision_storage_id, "owner")?
        } else if snapshot.relations.iter().any(|relation| {
            relation.source_id == revision_storage_id && relation.relation == "author"
        }) {
            related_user_id(snapshot, revision_storage_id, "author")?
        } else {
            return Err(invalid(revision_storage_id, "owner"));
        };
    let author_id =
        related_user_id_or_default(snapshot, revision_storage_id, "author", Some(&owner_id))?;
    user_tags.sort();
    Ok((
        LegacyWikiRevisionSnapshot {
            title: title_property_or_id(snapshot, revision_storage_id, page_id)?,
            body: body_property(snapshot, revision_storage_id)?.to_owned(),
            tags: user_tags,
            author_id,
            acl_rules,
            read_access: read_access.to_owned(),
            write_access: write_access.to_owned(),
            modified,
        },
        image_hashes,
        image_storage_ids,
    ))
}

fn has_matching_page_parent(
    snapshot: &LegacyEntityStorageSnapshot,
    revision_storage_id: u64,
    page_id: &str,
) -> bool {
    let Some(revision_id) = snapshot
        .properties
        .get(&revision_storage_id)
        .and_then(|properties| properties.get("id"))
        .and_then(Bson::as_str)
        .filter(|revision_id| *revision_id == page_id)
    else {
        return false;
    };
    let matching_parents = snapshot
        .relations
        .iter()
        .filter(|relation| {
            relation.target_id == revision_storage_id
                && relation.relation == "revision"
                && snapshot
                    .tags
                    .get(&relation.source_id)
                    .is_some_and(|tags| tags.contains("wiki") && !tags.contains("revision"))
                && snapshot
                    .properties
                    .get(&relation.source_id)
                    .and_then(|properties| properties.get("id"))
                    .and_then(Bson::as_str)
                    == Some(revision_id)
        })
        .count();
    matching_parents == 1
}

fn legacy_image_references(body: &str) -> BTreeSet<&str> {
    legacy_image_url_ranges(body)
        .into_iter()
        .map(|(_, hash)| hash)
        .collect()
}

fn legacy_image_url_ranges(body: &str) -> Vec<(std::ops::Range<usize>, &str)> {
    let mut ranges = Vec::new();
    let mut search_from = 0;
    while let Some(marker) = body[search_from..].find("](") {
        let url_start = search_from + marker + 2;
        let url_end = body[url_start..]
            .find([')', ' ', '\t', '\r', '\n'])
            .map(|offset| url_start + offset)
            .unwrap_or(body.len());
        let url = &body[url_start..url_end];
        if let Some(path) = url.strip_prefix("/img/") {
            let hash_len = path.bytes().take_while(u8::is_ascii_alphanumeric).count();
            let suffix = &path[hash_len..];
            if hash_len > 0 && (suffix.is_empty() || suffix.starts_with(['?', '#'])) {
                ranges.push((url_start..url_end, &path[..hash_len]));
            }
        }
        search_from = url_end.saturating_add(1).min(body.len());
    }
    ranges
}

fn parse_acl_rules(storage_id: u64, source: &str) -> Result<Vec<ObjectAclRule>, String> {
    parse_legacy_object_acl(None, Some(source), DEFAULT_WIKI_ACL)
        .map(|acl| acl.rules)
        .map_err(|_| invalid(storage_id, "acl"))
}

fn access_for_right(rules: &[ObjectAclRule], right: &str) -> &'static str {
    rules
        .iter()
        .find(|rule| rule.right == right)
        .map(|rule| access_mode_name(&rule.mode))
        .unwrap_or("private")
}

fn access_mode_name(mode: &AccessMode) -> &'static str {
    match mode {
        AccessMode::Private => "private",
        AccessMode::Shared => "shared",
        AccessMode::Public => "public",
        AccessMode::Role => "role",
        AccessMode::Permission => "permission",
        AccessMode::Users => "users",
        AccessMode::Inherit => "inherit",
    }
}

fn page_owner_id(
    snapshot: &LegacyEntityStorageSnapshot,
    page_storage_id: u64,
) -> Result<String, String> {
    let has_owner_relation = snapshot
        .relations
        .iter()
        .any(|relation| relation.source_id == page_storage_id && relation.relation == "owner");
    if !has_owner_relation {
        return Ok("admin".to_owned());
    }

    related_user_id(snapshot, page_storage_id, "owner")
}

fn related_user_id(
    snapshot: &LegacyEntityStorageSnapshot,
    source_id: u64,
    relation_name: &str,
) -> Result<String, String> {
    related_user_id_or_default(snapshot, source_id, relation_name, None)
}

fn related_user_id_or_default(
    snapshot: &LegacyEntityStorageSnapshot,
    source_id: u64,
    relation_name: &str,
    default_id: Option<&str>,
) -> Result<String, String> {
    let target_ids = snapshot
        .relations
        .iter()
        .filter(|relation| relation.source_id == source_id && relation.relation == relation_name)
        .map(|relation| relation.target_id)
        .collect::<Vec<_>>();
    let target_id = match target_ids.as_slice() {
        [] => {
            return default_id
                .map(str::to_owned)
                .ok_or_else(|| invalid(source_id, relation_name));
        }
        [target_id] => *target_id,
        _ => return Err(invalid(source_id, relation_name)),
    };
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

fn body_property(snapshot: &LegacyEntityStorageSnapshot, storage_id: u64) -> Result<&str, String> {
    match snapshot
        .properties
        .get(&storage_id)
        .and_then(|properties| properties.get("body"))
    {
        Some(Bson::String(body)) => Ok(body),
        None => Ok(""),
        Some(_) => Err(invalid(storage_id, "body")),
    }
}

fn title_property_or_id(
    snapshot: &LegacyEntityStorageSnapshot,
    storage_id: u64,
    id: &str,
) -> Result<String, String> {
    match snapshot
        .properties
        .get(&storage_id)
        .and_then(|properties| properties.get("title"))
    {
        Some(Bson::String(title)) => Ok(title.clone()),
        None => Ok(id.to_owned()),
        Some(_) => Err(invalid(storage_id, "title")),
    }
}

fn invalid(storage_id: u64, field: &str) -> String {
    format!("legacy Wiki page storage ID {storage_id} has invalid {field}")
}
