//! Extract NatSpec in one pass, skipping the duplicate ABI, sources and settings.

use serde::de::{DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

/// Documentation from the compiler's metadata.output object.
#[derive(Default)]
pub(super) struct CompilerDocs {
    /// Developer documentation, including parameter descriptions.
    pub(super) devdoc: Option<Value>,
    /// User-facing notices.
    pub(super) userdoc: Option<Value>,
}

#[derive(Deserialize)]
#[serde(field_identifier, rename_all = "lowercase")]
enum MetadataField {
    Output,
    Devdoc,
    Userdoc,
    #[serde(other)]
    Other,
}

enum MetadataVisitor {
    Root,
    Output,
}

impl<'de> Deserialize<'de> for CompilerDocs {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        de.deserialize_any(MetadataVisitor::Root)
    }
}

impl<'de> DeserializeSeed<'de> for MetadataVisitor {
    type Value = CompilerDocs;

    fn deserialize<D: Deserializer<'de>>(self, de: D) -> Result<Self::Value, D::Error> {
        de.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for MetadataVisitor {
    type Value = CompilerDocs;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("compiler metadata or its output")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut docs = CompilerDocs::default();
        while let Some(key) = map.next_key()? {
            match (&self, key) {
                (Self::Root, MetadataField::Output) => docs = map.next_value_seed(Self::Output)?,
                (Self::Output, MetadataField::Devdoc) => docs.devdoc = map.next_value()?,
                (Self::Output, MetadataField::Userdoc) => docs.userdoc = map.next_value()?,
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(docs)
    }

    fn visit_str<E>(self, s: &str) -> Result<Self::Value, E> {
        // solc's combined output encodes a JSON object once. Never recurse
        // into nested strings or accept a partial JSON document.
        if matches!(self, Self::Root) && s.trim_start().starts_with('{') {
            return Ok(serde_json::from_str(s).unwrap_or_default());
        }
        Ok(CompilerDocs::default())
    }

    // Non-object metadata is optional and must not mask top-level NatSpec.
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(CompilerDocs::default())
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(CompilerDocs::default())
    }

    fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
        Ok(CompilerDocs::default())
    }

    fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
        Ok(CompilerDocs::default())
    }

    fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
        Ok(CompilerDocs::default())
    }

    fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
        Ok(CompilerDocs::default())
    }
}
