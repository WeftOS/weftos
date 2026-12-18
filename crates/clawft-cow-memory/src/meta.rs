#![forbid(unsafe_code)]
//! Durable per-vector `text` and `tags`, stored as `rvf-runtime` 0.5
//! per-record metadata inside the same `.rvf` file as the vector.
//!
//! Before this module the two maps lived only in process memory, so a
//! reopened lineage lost every text and tag. They are now written with the
//! vector (`RvfStore::ingest_batch_with_metadata`) and rebuilt from the file
//! on [`BranchableMemory::open`](crate::BranchableMemory::open). There is no
//! JSON sidecar: the metadata is covered by the file's own segment hashes (and
//! by a sealed layer's digest), where a sidecar would be unauthenticated.
//!
//! # Field ids
//!
//! | id | value | meaning |
//! |----|-------|---------|
//! | 0  | u64 | record format version (`1`); always written |
//! | 1  | string | the vector's text |
//! | 2  | string | tags, as a JSON object with string values and sorted keys |
//! | 3, 4 | -- | reserved (source identifier, per-vector embedder); never written |
//!
//! # One record per ingested vector, and fields are merged
//!
//! Every ingested vector gets a record, even with no text and no tags. A
//! node's file inherits its parent's per-record metadata (a native COW child
//! and a `derive`d child both start from a full copy), and `rvf-runtime`
//! applies a record **field by field**: fields a record omits keep whatever
//! the node inherited. So a vector re-ingested without text would silently
//! keep its older text. [`record_for`] therefore names every field it owns
//! and sends an explicit `DeleteField` for a text or tags value that is
//! absent, which makes the newest ingest authoritative. The version field is
//! always present so every record is non-empty. Only vectors a node owns (its
//! own slab) are read back; inherited copies are ignored.
//!
//! # Legacy files
//!
//! A file written before this module has no per-record metadata: every owned
//! vector reads back with no text and no tags, exactly as before. A record
//! that is present but malformed (wrong value type, tags that are not a JSON
//! object of strings) is an error, never silently dropped.

use std::collections::{BTreeMap, HashMap, HashSet};

use rvf_runtime::{MetadataEntry, MetadataValue, RvfStore, VectorMetadata};

use crate::error::{CowMemoryError, Result};
use crate::types::VectorTags;

/// Field id of the record format version.
pub(crate) const FIELD_VERSION: u16 = 0;
/// The record format version this crate writes.
const RECORD_VERSION: u64 = 1;
/// Field id of a vector's text.
pub(crate) const FIELD_TEXT: u16 = 1;
/// Field id of a vector's tags.
pub(crate) const FIELD_TAGS: u16 = 2;

/// Build the per-record metadata for one ingested vector.
pub(crate) fn record_for(id: u64, text: Option<&str>, tags: &VectorTags) -> Result<VectorMetadata> {
    let mut fields = Vec::with_capacity(3);
    fields.push(MetadataEntry {
        field_id: FIELD_VERSION,
        value: MetadataValue::U64(RECORD_VERSION),
    });
    fields.push(MetadataEntry {
        field_id: FIELD_TEXT,
        value: match text {
            Some(text) => MetadataValue::String(text.to_string()),
            None => MetadataValue::DeleteField,
        },
    });
    if tags.is_empty() {
        fields.push(MetadataEntry {
            field_id: FIELD_TAGS,
            value: MetadataValue::DeleteField,
        });
    } else {
        // Sorted keys make the stored bytes independent of `HashMap` order.
        let sorted: BTreeMap<&String, &String> = tags.iter().collect();
        let json = serde_json::to_string(&sorted).map_err(|e| CowMemoryError::MetadataCorrupt {
            id,
            reason: format!("tags do not serialize: {e}"),
        })?;
        fields.push(MetadataEntry {
            field_id: FIELD_TAGS,
            value: MetadataValue::String(json),
        });
    }
    Ok(VectorMetadata {
        vector_id: id,
        fields,
        delete_record: false,
    })
}

/// The text and tags of the vectors `store` owns, minus `tombstones`.
pub(crate) type NodeMeta = (HashMap<u64, String>, HashMap<u64, VectorTags>);

/// Read back the texts and tags of every vector in `store`'s own slab.
pub(crate) fn load(store: &RvfStore, tombstones: &HashSet<u64>) -> Result<NodeMeta> {
    let mut texts = HashMap::new();
    let mut tags = HashMap::new();
    for (id, _) in store.iter_vectors() {
        if tombstones.contains(&id) {
            continue;
        }
        let Some(fields) = store.get_metadata(id) else {
            continue;
        };
        if let Some(text) = decode_text(id, &fields)? {
            texts.insert(id, text);
        }
        if let Some(t) = decode_tags(id, &fields)? {
            tags.insert(id, t);
        }
    }
    Ok((texts, tags))
}

/// Text of one vector, from a record read with `RvfStore::get_metadata`.
pub(crate) fn decode_text(id: u64, fields: &[MetadataEntry]) -> Result<Option<String>> {
    match fields.iter().find(|f| f.field_id == FIELD_TEXT) {
        None => Ok(None),
        Some(MetadataEntry {
            value: MetadataValue::String(text),
            ..
        }) => Ok(Some(text.clone())),
        Some(MetadataEntry {
            value: MetadataValue::DeleteField | MetadataValue::Null,
            ..
        }) => Ok(None),
        Some(_) => Err(CowMemoryError::MetadataCorrupt {
            id,
            reason: "text field is not a string".into(),
        }),
    }
}

/// Tags of one vector, from a record read with `RvfStore::get_metadata`.
pub(crate) fn decode_tags(id: u64, fields: &[MetadataEntry]) -> Result<Option<VectorTags>> {
    match fields.iter().find(|f| f.field_id == FIELD_TAGS) {
        None => Ok(None),
        Some(MetadataEntry {
            value: MetadataValue::String(json),
            ..
        }) => serde_json::from_str::<VectorTags>(json)
            .map(Some)
            .map_err(|e| CowMemoryError::MetadataCorrupt {
                id,
                reason: format!("tags are not a JSON object of strings: {e}"),
            }),
        Some(MetadataEntry {
            value: MetadataValue::DeleteField | MetadataValue::Null,
            ..
        }) => Ok(None),
        Some(_) => Err(CowMemoryError::MetadataCorrupt {
            id,
            reason: "tags field is not a string".into(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_round_trips_text_and_tags_with_stable_bytes() {
        let mut tags = VectorTags::new();
        tags.insert("role".into(), "user".into());
        tags.insert("turn".into(), "7".into());
        let rec = record_for(9, Some("hello"), &tags).expect("record");
        assert_eq!(rec.vector_id, 9);
        assert_eq!(
            decode_text(9, &rec.fields).unwrap().as_deref(),
            Some("hello")
        );
        assert_eq!(decode_tags(9, &rec.fields).unwrap(), Some(tags.clone()));
        // Keys are sorted in the stored JSON.
        let Some(MetadataEntry {
            value: MetadataValue::String(json),
            ..
        }) = rec.fields.iter().find(|f| f.field_id == FIELD_TAGS)
        else {
            panic!("no tags field");
        };
        assert_eq!(json, r#"{"role":"user","turn":"7"}"#);
    }

    #[test]
    fn empty_item_still_gets_a_non_empty_record() {
        let rec = record_for(1, None, &VectorTags::new()).expect("record");
        // Version, plus an explicit DeleteField for each absent value.
        assert_eq!(rec.fields.len(), 3);
        assert!(
            rec.fields
                .iter()
                .any(|f| f.field_id == FIELD_TEXT && f.value == MetadataValue::DeleteField)
        );
        assert!(
            rec.fields
                .iter()
                .any(|f| f.field_id == FIELD_TAGS && f.value == MetadataValue::DeleteField)
        );
        assert!(!rec.delete_record);
        assert_eq!(decode_text(1, &rec.fields).unwrap(), None);
        assert_eq!(decode_tags(1, &rec.fields).unwrap(), None);
    }

    #[test]
    fn malformed_fields_are_errors_not_silent_drops() {
        let bad_type = [MetadataEntry {
            field_id: FIELD_TEXT,
            value: MetadataValue::U64(3),
        }];
        assert!(matches!(
            decode_text(4, &bad_type),
            Err(CowMemoryError::MetadataCorrupt { id: 4, .. })
        ));
        let bad_json = [MetadataEntry {
            field_id: FIELD_TAGS,
            value: MetadataValue::String("[1,2]".into()),
        }];
        assert!(matches!(
            decode_tags(5, &bad_json),
            Err(CowMemoryError::MetadataCorrupt { id: 5, .. })
        ));
    }
}
