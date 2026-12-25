//! Foundry artifact JSON parser — deserializes ABI and NatSpec into [`ContractIr`].

mod metadata;

use self::metadata::CompilerDocs;
use crate::{signature::signature, types::*};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;

/// Error returned by artifact and type-string parsing functions.
#[derive(Debug, thiserror::Error)]
pub enum ParseError {
    /// The artifact JSON could not be parsed.
    #[error("failed to parse artifact JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// A type string did not match any known Solidity type.
    #[error("unknown Solidity type: '{0}'")]
    UnknownType(String),
    /// A `uintN`/`intN` bit width was out of range or not a multiple of 8.
    #[error("invalid bit width in '{0}': must be a multiple of 8 in range 8–256")]
    InvalidBitWidth(String),
    /// A `bytesN` size was out of range; valid range is 1–32.
    #[error("invalid bytesN size in '{0}': must be in range 1–32")]
    InvalidBytesN(String),
    /// An explicitly supplied state mutability was not a supported ABI value.
    #[error("unknown ABI state mutability: '{0}'")]
    InvalidStateMutability(String),
    /// A known state mutability was not valid for this kind of ABI item.
    #[error("invalid state mutability '{state_mutability}' for ABI {item_type}")]
    InvalidItemMutability {
        /// ABI item kind, such as `constructor` or `receive`.
        item_type: String,
        /// Explicit state mutability from the ABI.
        state_mutability: String,
    },
    /// A tuple ABI type had no components.
    #[error("tuple has no components")]
    EmptyTuple,
    /// Combined tuple and array nesting exceeds the runtime's supported depth.
    #[error("ABI type nesting exceeds 64")]
    TypeTooDeep,
    /// A function, event, or error is missing its name.
    #[error("ABI {0} requires a non-empty name")]
    MissingName(String),
    /// A special entry is present more than once.
    #[error("duplicate ABI {0}")]
    DuplicateItem(String),
    /// A type parse error with additional context about which parameter it occurred in.
    #[error("in {context}: {source}")]
    InParam {
        /// Human-readable context (e.g. `"param 'amount'"`).
        context: String,
        /// The underlying parse error.
        #[source]
        source: Box<ParseError>,
    },
}

/// Convenience alias used throughout this module.
type Result<T> = std::result::Result<T, ParseError>;

// ── Raw artifact deserialization ────────────────────────────────────────────

#[derive(Deserialize)]
struct Artifact {
    abi: Vec<Value>,
    #[serde(default)]
    metadata: CompilerDocs,
    devdoc: Option<Value>,
    userdoc: Option<Value>,
    #[serde(rename = "methodIdentifiers")]
    method_identifiers: Option<Value>,
}

impl Artifact {
    /// Whether solc hashed a source-level struct name into this selector.
    ///
    /// Library functions list struct parameters as ordinary tuples, but their
    /// selectors use names such as `Logic.Plain`. Only the artifact's own
    /// selector table can tell these functions apart.
    fn has_library_selector(&self, name: &str, inputs: &[AbiParam]) -> bool {
        let Some(Value::Object(methods)) = &self.method_identifiers else {
            return false;
        };
        inputs.iter().any(|input| contains_tuple(&input.ty))
            && !methods.contains_key(&signature(name, inputs.iter().map(|input| &input.ty)))
            && methods
                .keys()
                .any(|method| method.split('(').next() == Some(name))
    }
}

#[derive(Deserialize, Default)]
struct RawDocEntry {
    details: Option<String>,
    #[serde(default)]
    params: HashMap<String, String>,
    #[serde(default)]
    returns: HashMap<String, String>,
}

// ── ABI item deserialization ────────────────────────────────────────────────

// Borrow strings from the preserved ABI tree until the IR needs to own them.
#[derive(Deserialize)]
struct RawAbiItem<'a> {
    #[serde(rename = "type")]
    ty: &'a str,
    #[serde(default)]
    name: Option<&'a str>,
    #[serde(default)]
    inputs: Vec<RawParam<'a>>,
    #[serde(default)]
    outputs: Vec<RawParam<'a>>,
    #[serde(rename = "stateMutability")]
    state_mutability: Option<&'a str>,
    #[serde(default)]
    constant: bool,
    #[serde(default)]
    payable: bool,
    #[serde(default)]
    anonymous: bool,
}

impl RawAbiItem<'_> {
    fn required_name(&self) -> Result<String> {
        self.name
            .filter(|name| !name.trim().is_empty())
            .map(str::to_owned)
            .ok_or_else(|| ParseError::MissingName(self.ty.to_owned()))
    }

    /// Returns a type that bindings cannot encode in a named item.
    fn unsupported_type(&self) -> Option<&str> {
        if !matches!(self.ty, "function" | "event" | "error") {
            return None;
        }
        self.inputs
            .iter()
            .chain(&self.outputs)
            .find_map(RawParam::unsupported_type)
    }

    fn mutability(&self) -> Result<StateMutability> {
        // Older ABIs only carry boolean flags. Modern stateMutability wins.
        let legacy = if self.constant && self.ty == "function" {
            Some("view")
        } else if self.payable {
            Some("payable")
        } else {
            None
        };
        parse_state_mutability(self.ty, self.state_mutability.or(legacy))
    }
}

#[derive(Deserialize)]
struct RawParam<'a> {
    #[serde(default)]
    name: &'a str,
    #[serde(rename = "type")]
    ty: &'a str,
    #[serde(rename = "internalType")]
    internal_type: Option<&'a str>,
    #[serde(default)]
    components: Vec<RawParam<'a>>,
    #[serde(default)]
    indexed: bool,
}

impl RawParam<'_> {
    /// Finds a type that solc emits but contract SDKs cannot encode.
    ///
    /// External function pointers use the type `function`. Public library
    /// functions spell enums, contracts, and storage pointers with their source
    /// names, and their selectors hash those names too. Mapping such a type to
    /// its underlying ABI type would silently produce the wrong selector.
    fn unsupported_type(&self) -> Option<&str> {
        let library_name = ["enum ", "contract "]
            .iter()
            .any(|kind| self.internal_type.and_then(|ty| ty.strip_prefix(kind)) == Some(self.ty));
        if library_name
            || self.ty.ends_with(" storage")
            || self.ty.split('[').next() == Some("function")
        {
            return Some(self.ty);
        }
        self.components.iter().find_map(RawParam::unsupported_type)
    }
}

fn contains_tuple(ty: &SolType) -> bool {
    match ty {
        SolType::Tuple(_) => true,
        SolType::Array(inner) | SolType::FixedArray(inner, _) => contains_tuple(inner),
        SolType::Uint(_)
        | SolType::Int(_)
        | SolType::Bool
        | SolType::Address
        | SolType::Bytes
        | SolType::BytesN(_)
        | SolType::StringType => false,
    }
}

// ── SolType parsing ─────────────────────────────────────────────────────────

fn parse_sol_type(ty_str: &str, components: &[RawParam<'_>]) -> Result<SolType> {
    parse_nested_type(ty_str, components, 0)
}

fn parse_nested_type(ty_str: &str, components: &[RawParam<'_>], depth: usize) -> Result<SolType> {
    // A single JSON string can contain arbitrarily many array suffixes.
    if depth > 64 {
        return Err(ParseError::TypeTooDeep);
    }
    // Dynamic array: strip trailing []
    if let Some(rest) = ty_str.strip_suffix("[]") {
        let inner = parse_nested_type(rest, components, depth + 1)?;
        return Ok(SolType::Array(Box::new(inner)));
    }

    // Fixed array: strip trailing [N]
    if ty_str.ends_with(']')
        && let Some(bracket) = ty_str.rfind('[')
        && ty_str[bracket + 1..ty_str.len() - 1]
            .bytes()
            .all(|byte| byte.is_ascii_digit())
        && let Ok(size) = ty_str[bracket + 1..ty_str.len() - 1].parse::<usize>()
    {
        let inner = parse_nested_type(&ty_str[..bracket], components, depth + 1)?;
        return Ok(SolType::FixedArray(Box::new(inner), size));
    }

    match ty_str {
        "bool" => Ok(SolType::Bool),
        "address" => Ok(SolType::Address),
        "bytes" => Ok(SolType::Bytes),
        "string" => Ok(SolType::StringType),
        "tuple" => {
            if components.is_empty() {
                return Err(ParseError::EmptyTuple);
            }
            let fields = components
                .iter()
                .map(|c| {
                    Ok(TupleComponent {
                        name: c.name.to_owned(),
                        ty: parse_nested_type(c.ty, &c.components, depth + 1)?,
                        internal_type: c.internal_type.map(str::to_owned),
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(SolType::Tuple(fields))
        }
        s if s.starts_with("uint") => {
            let suffix = &s[4..];
            if !suffix.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(ParseError::InvalidBitWidth(s.to_string()));
            }
            let bits: u16 = if suffix.is_empty() {
                256
            } else {
                suffix
                    .parse()
                    .map_err(|_| ParseError::InvalidBitWidth(s.to_string()))?
            };
            if bits == 0 || bits > 256 || !bits.is_multiple_of(8) {
                return Err(ParseError::InvalidBitWidth(s.to_string()));
            }
            Ok(SolType::Uint(bits))
        }
        s if s.starts_with("int") => {
            let suffix = &s[3..];
            if !suffix.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(ParseError::InvalidBitWidth(s.to_string()));
            }
            let bits: u16 = if suffix.is_empty() {
                256
            } else {
                suffix
                    .parse()
                    .map_err(|_| ParseError::InvalidBitWidth(s.to_string()))?
            };
            if bits == 0 || bits > 256 || !bits.is_multiple_of(8) {
                return Err(ParseError::InvalidBitWidth(s.to_string()));
            }
            Ok(SolType::Int(bits))
        }
        s if s.starts_with("bytes") && s.len() > 5 => {
            if !s[5..].bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(ParseError::InvalidBytesN(s.to_string()));
            }
            let n: u8 = s[5..]
                .parse()
                .map_err(|_| ParseError::InvalidBytesN(s.to_string()))?;
            if n == 0 || n > 32 {
                return Err(ParseError::InvalidBytesN(s.to_string()));
            }
            Ok(SolType::BytesN(n))
        }
        _ => Err(ParseError::UnknownType(ty_str.to_string())),
    }
}

fn raw_param_to_abi_param(p: &RawParam<'_>) -> Result<AbiParam> {
    Ok(AbiParam {
        name: p.name.to_owned(),
        ty: parse_sol_type(p.ty, &p.components).map_err(|e| ParseError::InParam {
            context: format!("param '{}'", p.name),
            source: Box::new(e),
        })?,
        internal_type: p.internal_type.map(str::to_owned),
    })
}

fn raw_param_to_event_param(p: &RawParam<'_>) -> Result<AbiEventParam> {
    Ok(AbiEventParam {
        name: p.name.to_owned(),
        ty: parse_sol_type(p.ty, &p.components).map_err(|e| ParseError::InParam {
            context: format!("event param '{}'", p.name),
            source: Box::new(e),
        })?,
        indexed: p.indexed,
        internal_type: p.internal_type.map(str::to_owned),
    })
}

fn parse_state_mutability(item_type: &str, s: Option<&str>) -> Result<StateMutability> {
    let mutability = match s {
        Some("pure") => StateMutability::Pure,
        Some("view") => StateMutability::View,
        Some("payable") => StateMutability::Payable,
        None if item_type == "receive" => StateMutability::Payable,
        Some("nonpayable") | None => StateMutability::NonPayable,
        Some(unknown) => return Err(ParseError::InvalidStateMutability(unknown.to_string())),
    };
    let valid = match mutability {
        StateMutability::Pure | StateMutability::View => item_type == "function",
        StateMutability::NonPayable => item_type != "receive",
        StateMutability::Payable => true,
    };
    if !valid {
        return Err(ParseError::InvalidItemMutability {
            item_type: item_type.to_string(),
            state_mutability: s
                .expect("invalid item mutability must be explicit")
                .to_string(),
        });
    }
    Ok(mutability)
}

// ── NatSpec extraction ──────────────────────────────────────────────────────

struct Docs<'a> {
    dev: Option<&'a Value>,
    user: Option<&'a Value>,
}

impl Docs<'_> {
    fn contract(&self) -> Option<NatSpec> {
        let notice = self
            .user
            .and_then(|v| v.get("notice"))
            .and_then(Value::as_str);
        let details = self
            .dev
            .and_then(|v| v.get("details"))
            .and_then(Value::as_str);
        (notice.is_some() || details.is_some()).then(|| NatSpec {
            notice: notice.map(str::to_owned),
            dev: details.map(str::to_owned),
            ..Default::default()
        })
    }

    fn item<'a>(
        &self,
        section: &str,
        name: &str,
        inputs: impl Iterator<Item = &'a SolType>,
    ) -> Option<NatSpec> {
        let entries = |value: &&Value| value.as_object().is_some_and(|map| !map.is_empty());
        let dev = self.dev.and_then(|v| v.get(section)).filter(entries);
        let user = self.user.and_then(|v| v.get(section)).filter(entries);
        if dev.is_none() && user.is_none() {
            return None;
        }
        let sig = signature(name, inputs);
        // solc emits arrays for custom errors sharing a signature. The IR
        // stores one entry per signature. Older artifacts use plain objects.
        fn entry(value: &Value) -> Option<&Value> {
            match value {
                Value::Array(entries) => entries.iter().find(|entry| entry.is_object()),
                Value::Object(_) => Some(value),
                _ => None,
            }
        }
        let dev = dev.and_then(|map| map.get(&sig)).and_then(entry);
        let user = user.and_then(|map| map.get(&sig)).and_then(entry);
        if dev.is_none() && user.is_none() {
            return None;
        }
        let dev = dev
            .and_then(|v| RawDocEntry::deserialize(v).ok())
            .unwrap_or_default();
        Some(NatSpec {
            notice: user
                .and_then(|v| v.get("notice")?.as_str())
                .map(str::to_owned),
            dev: dev.details,
            params: dev.params,
            returns: dev.returns,
        })
    }
}

impl ContractIr {
    /// Maps canonical function signatures to their positions in the original ABI.
    ///
    /// Overloads in [`ContractIr::functions`] follow selector order, while ABI
    /// consumers must use the original array order. Missing or malformed entries
    /// in a manually constructed IR are skipped.
    pub fn function_abi_indices(&self) -> HashMap<String, usize> {
        let mut indices = HashMap::new();
        for (index, item) in self.raw_abi.as_array().into_iter().flatten().enumerate() {
            if item.get("type").and_then(Value::as_str) != Some("function") {
                continue;
            }
            let Ok(raw) = RawAbiItem::deserialize(item) else {
                continue;
            };
            let Some(name) = raw.name else { continue };
            let Ok(types) = raw
                .inputs
                .iter()
                .map(|input| parse_sol_type(input.ty, &input.components))
                .collect::<Result<Vec<_>>>()
            else {
                continue;
            };
            indices.insert(signature(name, &types), index);
        }
        indices
    }
}

// ── Main parse entry point ──────────────────────────────────────────────────

/// Parses a single Solidity type string (no tuple components) into a [`SolType`].
///
/// Useful for fuzz testing and validating type strings in isolation.
pub fn parse_type_string(ty_str: &str) -> Result<SolType> {
    parse_sol_type(ty_str, &[])
}

/// Parses a Foundry artifact JSON string into a [`ContractIr`].
///
/// `name` is the contract name (e.g. `"ERC20"`).
/// `json` is the full content of `out/<Name>.sol/<Name>.json`.
///
/// Functions, events, and errors with types that contract SDKs cannot encode,
/// such as function pointers and library enum parameters, are logged as
/// warnings and omitted from every field, including [`ContractIr::raw_abi`].
pub fn parse_artifact(name: &str, json: &str) -> Result<ContractIr> {
    let mut artifact: Artifact = serde_json::from_str(json)?;

    let output = std::mem::take(&mut artifact.metadata);
    let docs = Docs {
        dev: output
            .devdoc
            .as_ref()
            .filter(|doc| doc.is_object())
            .or(artifact.devdoc.as_ref()),
        user: output
            .userdoc
            .as_ref()
            .filter(|doc| doc.is_object())
            .or(artifact.userdoc.as_ref()),
    };

    let mut functions = Vec::new();
    let mut events = Vec::new();
    let mut errors = Vec::new();
    let mut constructor = None;
    let mut has_fallback = false;
    let mut has_receive = false;

    let mut skipped = Vec::new();

    for (index, value) in artifact.abi.iter().enumerate() {
        let item = RawAbiItem::deserialize(value)?;
        if let Some(ty) = item.unsupported_type() {
            tracing::warn!(
                "abi-typegen: skipping {} '{}' in '{name}': bindings cannot encode type '{ty}'",
                item.ty,
                item.required_name()?,
            );
            skipped.push(index);
            continue;
        }
        match item.ty {
            "function" => {
                let function = item.required_name()?;
                let inputs: Vec<AbiParam> = item
                    .inputs
                    .iter()
                    .map(raw_param_to_abi_param)
                    .collect::<Result<_>>()?;
                let outputs: Vec<AbiParam> = item
                    .outputs
                    .iter()
                    .map(raw_param_to_abi_param)
                    .collect::<Result<_>>()?;
                if artifact.has_library_selector(&function, &inputs) {
                    tracing::warn!(
                        "abi-typegen: skipping function '{function}' in '{name}': its library selector uses struct names"
                    );
                    skipped.push(index);
                    continue;
                }
                let natspec = docs.item("methods", &function, inputs.iter().map(|input| &input.ty));
                functions.push(AbiFunction {
                    name: function,
                    inputs,
                    outputs,
                    state_mutability: item.mutability()?,
                    natspec,
                });
            }
            "event" => {
                let name = item.required_name()?;
                let inputs: Vec<AbiEventParam> = item
                    .inputs
                    .iter()
                    .map(raw_param_to_event_param)
                    .collect::<Result<_>>()?;
                let natspec = docs.item("events", &name, inputs.iter().map(|input| &input.ty));
                events.push(AbiEvent {
                    name,
                    inputs,
                    anonymous: item.anonymous,
                    natspec,
                });
            }
            "error" => {
                let name = item.required_name()?;
                let inputs: Vec<AbiParam> = item
                    .inputs
                    .iter()
                    .map(raw_param_to_abi_param)
                    .collect::<Result<_>>()?;
                let natspec = docs.item("errors", &name, inputs.iter().map(|input| &input.ty));
                errors.push(AbiError {
                    name,
                    inputs,
                    natspec,
                });
            }
            "constructor" => {
                if constructor.is_some() {
                    return Err(ParseError::DuplicateItem(item.ty.to_owned()));
                }
                let inputs: Vec<AbiParam> = item
                    .inputs
                    .iter()
                    .map(raw_param_to_abi_param)
                    .collect::<Result<_>>()?;
                constructor = Some(AbiConstructor {
                    inputs,
                    state_mutability: item.mutability()?,
                });
            }
            "fallback" => {
                if has_fallback {
                    return Err(ParseError::DuplicateItem(item.ty.to_owned()));
                }
                item.mutability()?;
                has_fallback = true;
            }
            "receive" => {
                if has_receive {
                    return Err(ParseError::DuplicateItem(item.ty.to_owned()));
                }
                item.mutability()?;
                has_receive = true;
            }
            unknown => {
                tracing::warn!(
                    item_type = unknown,
                    "abi-typegen: skipping unknown ABI item type"
                );
            }
        }
    }

    // SDKs reject an entire ABI over one unknown type, so the embedded ABI must
    // list the same items as the bindings.
    for index in skipped.into_iter().rev() {
        artifact.abi.remove(index);
    }

    // Numbered aliases must retain solc's selector order even when another
    // compiler enumerates overloads differently. Reorder only same-name slots;
    // parameter order, unrelated functions, and the preserved ABI stay intact.
    let mut first_positions = HashMap::new();
    let mut overloads = HashMap::new();
    for (index, function) in functions.iter().enumerate() {
        let first = *first_positions
            .entry(function.name.as_str())
            .or_insert(index);
        if index != first {
            overloads
                .entry(first)
                .or_insert_with(|| vec![first])
                .push(index);
        }
    }
    for indices in overloads.into_values() {
        // Sort positions and apply permutation cycles in place. A function
        // can own a large tree of nested tuple types and documentation.
        let mut order: Vec<_> = (0..indices.len()).collect();
        order.sort_by_cached_key(|&i| functions[indices[i]].selector());
        for start in 0..order.len() {
            let mut current = start;
            while order[current] != start {
                let next = std::mem::replace(&mut order[current], current);
                functions.swap(indices[current], indices[next]);
                current = next;
            }
            order[current] = current;
        }
    }

    Ok(ContractIr {
        name: name.to_string(),
        constructor,
        functions,
        events,
        errors,
        has_fallback,
        has_receive,
        natspec: docs.contract(),
        raw_abi: Value::Array(artifact.abi),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── parse_sol_type tests ─────────────────────────────────────────────

    #[test]
    fn parses_basic_types() {
        assert_eq!(parse_sol_type("bool", &[]).unwrap(), SolType::Bool);
        assert_eq!(parse_sol_type("address", &[]).unwrap(), SolType::Address);
        assert_eq!(parse_sol_type("bytes", &[]).unwrap(), SolType::Bytes);
        assert_eq!(parse_sol_type("string", &[]).unwrap(), SolType::StringType);
    }

    #[test]
    fn parses_uint_variants() {
        assert_eq!(parse_sol_type("uint256", &[]).unwrap(), SolType::Uint(256));
        assert_eq!(parse_sol_type("uint8", &[]).unwrap(), SolType::Uint(8));
        assert_eq!(parse_sol_type("uint", &[]).unwrap(), SolType::Uint(256));
        assert_eq!(parse_sol_type("int128", &[]).unwrap(), SolType::Int(128));
    }

    #[test]
    fn type_sizes_reject_signed_numeric_suffixes() {
        for ty in ["uint+8", "int+32", "bytes+1", "uint256[+2]", "bool[+1][]"] {
            assert!(
                parse_type_string(ty).is_err(),
                "accepted invalid ABI type {ty}"
            );
        }
    }

    #[test]
    fn parses_bytesn() {
        assert_eq!(parse_sol_type("bytes32", &[]).unwrap(), SolType::BytesN(32));
        assert_eq!(parse_sol_type("bytes1", &[]).unwrap(), SolType::BytesN(1));
    }

    #[test]
    fn parses_dynamic_array() {
        assert_eq!(
            parse_sol_type("address[]", &[]).unwrap(),
            SolType::Array(Box::new(SolType::Address))
        );
        assert_eq!(
            parse_sol_type("uint256[]", &[]).unwrap(),
            SolType::Array(Box::new(SolType::Uint(256)))
        );
    }

    #[test]
    fn parses_fixed_array() {
        assert_eq!(
            parse_sol_type("uint256[3]", &[]).unwrap(),
            SolType::FixedArray(Box::new(SolType::Uint(256)), 3)
        );
    }

    #[test]
    fn parses_nested_array() {
        assert_eq!(
            parse_sol_type("address[][]", &[]).unwrap(),
            SolType::Array(Box::new(SolType::Array(Box::new(SolType::Address))))
        );
    }

    #[test]
    fn parses_tuple() {
        let comps = vec![
            RawParam {
                name: "shares",
                ty: "uint256",
                internal_type: None,
                components: vec![],
                indexed: false,
            },
            RawParam {
                name: "token",
                ty: "address",
                internal_type: Some("address"),
                components: vec![],
                indexed: false,
            },
        ];
        let ty = parse_sol_type("tuple", &comps).unwrap();
        assert_eq!(
            ty,
            SolType::Tuple(vec![
                TupleComponent {
                    name: "shares".into(),
                    ty: SolType::Uint(256),
                    internal_type: None,
                },
                TupleComponent {
                    name: "token".into(),
                    ty: SolType::Address,
                    internal_type: Some("address".into()),
                },
            ])
        );
    }

    #[test]
    fn unknown_type_errors() {
        assert!(parse_sol_type("mapping(address=>uint256)", &[]).is_err());
    }

    #[test]
    fn canonical_type_str_expands_tuple() {
        // Test that NatSpec lookup works for struct params
        // Build a minimal artifact JSON with a struct param function
        let json = r#"{
            "abi": [{
                "type": "function",
                "name": "doThing",
                "inputs": [{
                    "name": "pos",
                    "type": "tuple",
                    "internalType": "struct Foo.Position",
                    "components": [
                        {"name": "x", "type": "uint256", "internalType": "uint256", "components": []},
                        {"name": "y", "type": "address", "internalType": "address", "components": []}
                    ]
                }],
                "outputs": [],
                "stateMutability": "nonpayable"
            }],
            "bytecode": {"object": "0x"},
            "deployedBytecode": {"object": "0x"},
            "methodIdentifiers": {},
            "rawMetadata": "",
            "metadata": {
                "language": "Solidity",
                "output": {
                    "devdoc": {
                        "kind": "dev",
                        "version": 1,
                        "methods": {
                            "doThing((uint256,address))": {
                                "params": {"pos": "The position struct"}
                            }
                        }
                    },
                    "userdoc": {"kind": "user", "version": 1, "methods": {}}
                }
            }
        }"#;
        let ir = parse_artifact("Foo", json).unwrap();
        let f = ir.functions.iter().find(|f| f.name == "doThing").unwrap();
        let ns = f
            .natspec
            .as_ref()
            .expect("NatSpec should be found via canonical tuple signature");
        assert_eq!(
            ns.params.get("pos").map(|s| s.as_str()),
            Some("The position struct")
        );
    }

    // ── parse_artifact tests ─────────────────────────────────────────────

    fn erc20_json() -> String {
        std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/erc20.json"),
        )
        .unwrap()
    }

    fn vault_json() -> String {
        std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/vault.json"),
        )
        .unwrap()
    }

    fn minimal_json() -> String {
        std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/minimal.json"),
        )
        .unwrap()
    }

    #[test]
    fn parses_erc20() {
        let ir = parse_artifact("ERC20", &erc20_json()).unwrap();
        assert_eq!(ir.name, "ERC20");
        assert_eq!(ir.functions.len(), 9);
        assert_eq!(ir.events.len(), 2);
        assert_eq!(ir.errors.len(), 2);
        assert!(ir.constructor.is_some());
        assert!(!ir.has_fallback);
        assert!(!ir.has_receive);
    }

    #[test]
    fn erc20_natspec_extracted() {
        let ir = parse_artifact("ERC20", &erc20_json()).unwrap();
        let transfer = ir.functions.iter().find(|f| f.name == "transfer").unwrap();
        let ns = transfer.natspec.as_ref().unwrap();
        assert_eq!(ns.notice.as_deref(), Some("Transfer tokens to a recipient"));
        assert_eq!(
            ns.params.get("to").map(|s| s.as_str()),
            Some("Recipient address")
        );
    }

    #[test]
    fn parses_vault_with_overloads() {
        let ir = parse_artifact("Vault", &vault_json()).unwrap();
        let deposit_fns: Vec<_> = ir
            .functions
            .iter()
            .filter(|f| f.name == "deposit")
            .collect();
        assert_eq!(deposit_fns.len(), 2);
        assert_eq!(deposit_fns[0].signature(), "deposit(uint256,address)");
        assert_eq!(deposit_fns[1].signature(), "deposit(uint256)");
        assert!(deposit_fns[0].selector() < deposit_fns[1].selector());
    }

    #[test]
    #[cfg_attr(coverage_nightly, coverage(off))]
    fn parses_vault_tuple_output() {
        let ir = parse_artifact("Vault", &vault_json()).unwrap();
        let get_pos = ir
            .functions
            .iter()
            .find(|f| f.name == "getPosition")
            .unwrap();
        assert_eq!(get_pos.outputs.len(), 1);
        assert!(matches!(&get_pos.outputs[0].ty, SolType::Tuple(c) if c.len() == 3));
        let SolType::Tuple(comps) = &get_pos.outputs[0].ty else {
            unreachable!()
        };
        assert_eq!(comps[0].name, "shares");
        assert_eq!(comps[0].ty, SolType::Uint(256));
    }

    #[test]
    fn parses_vault_receive() {
        let ir = parse_artifact("Vault", &vault_json()).unwrap();
        assert!(ir.has_receive);
        assert!(!ir.has_fallback);
    }

    #[test]
    fn parses_minimal() {
        let ir = parse_artifact("Minimal", &minimal_json()).unwrap();
        assert!(ir.constructor.is_some());
        assert!(ir.functions.is_empty());
        assert!(ir.events.is_empty());
        assert!(ir.errors.is_empty());
    }

    // ── malformed type rejection ────────────────────────────────────────

    #[test]
    fn rejects_malformed_uint() {
        assert!(parse_sol_type("uintfoo", &[]).is_err());
        assert!(parse_sol_type("uint-8", &[]).is_err());
        assert!(parse_sol_type("uint99999", &[]).is_err());
    }

    #[test]
    fn rejects_out_of_range_uint() {
        assert!(parse_sol_type("uint0", &[]).is_err());
        assert!(parse_sol_type("uint9", &[]).is_err(), "not a multiple of 8");
        assert!(parse_sol_type("uint257", &[]).is_err());
    }

    #[test]
    fn rejects_malformed_int() {
        assert!(parse_sol_type("intabc", &[]).is_err());
        assert!(parse_sol_type("int-16", &[]).is_err());
    }

    #[test]
    fn rejects_out_of_range_int() {
        assert!(parse_sol_type("int0", &[]).is_err());
        assert!(parse_sol_type("int9", &[]).is_err(), "not a multiple of 8");
        assert!(parse_sol_type("int257", &[]).is_err());
    }

    #[test]
    fn rejects_out_of_range_bytesn() {
        assert!(parse_sol_type("bytes0", &[]).is_err());
        assert!(parse_sol_type("bytes33", &[]).is_err());
    }

    #[test]
    fn bracket_with_non_numeric_size_falls_through() {
        // "uint256[abc]" has brackets but non-numeric size → falls through to unknown type
        assert!(parse_sol_type("uint256[abc]", &[]).is_err());
        // "address[xyz]" likewise
        assert!(parse_sol_type("address[xyz]", &[]).is_err());
    }

    #[test]
    fn closing_bracket_without_opening_falls_through() {
        // Ends with ']' but no '[' → rfind returns None → falls through
        assert!(parse_sol_type("weird]", &[]).is_err());
    }

    #[test]
    fn bare_uint_int_defaults_to_256() {
        assert_eq!(parse_sol_type("uint", &[]).unwrap(), SolType::Uint(256));
        assert_eq!(parse_sol_type("int", &[]).unwrap(), SolType::Int(256));
    }

    // ── unnamed param handling ──────────────────────────────────────────

    #[test]
    fn parses_unnamed_params() {
        let json = r#"{
            "abi": [{
                "type": "function",
                "name": "get",
                "inputs": [],
                "outputs": [
                    {"name": "", "type": "uint256", "internalType": "uint256", "components": []},
                    {"name": "", "type": "address", "internalType": "address", "components": []}
                ],
                "stateMutability": "view"
            }]
        }"#;
        let ir = parse_artifact("Test", json).unwrap();
        let f = &ir.functions[0];
        assert_eq!(f.outputs[0].name, "");
        assert_eq!(f.outputs[1].name, "");
    }

    // ── artifact without metadata ───────────────────────────────────────

    #[test]
    fn parses_artifact_without_metadata() {
        let json = r#"{"abi": [{"type": "receive", "stateMutability": "payable"}]}"#;
        let ir = parse_artifact("NoMeta", json).unwrap();
        assert!(ir.natspec.is_none());
        assert!(ir.has_receive);
    }

    // ── contract-level NatSpec ──────────────────────────────────────────

    #[test]
    fn contract_level_natspec() {
        let json = r#"{
            "abi": [],
            "metadata": {
                "output": {
                    "devdoc": {"details": "Dev description of contract"},
                    "userdoc": {"notice": "User notice for contract", "methods": {}}
                }
            }
        }"#;
        let ir = parse_artifact("Documented", json).unwrap();
        let ns = ir.natspec.as_ref().expect("should have contract natspec");
        assert_eq!(ns.notice.as_deref(), Some("User notice for contract"));
        assert_eq!(ns.dev.as_deref(), Some("Dev description of contract"));
    }

    #[test]
    fn contract_level_natspec_dev_only() {
        let json = r#"{
            "abi": [],
            "metadata": {
                "output": {
                    "devdoc": {"details": "internal docs"},
                    "userdoc": {"methods": {}}
                }
            }
        }"#;
        let ir = parse_artifact("DevOnly", json).unwrap();
        let ns = ir.natspec.as_ref().expect("should have contract natspec");
        assert!(ns.notice.is_none());
        assert_eq!(ns.dev.as_deref(), Some("internal docs"));
    }

    #[test]
    fn no_contract_natspec_when_absent() {
        let json = r#"{
            "abi": [],
            "metadata": {
                "output": {
                    "devdoc": {"methods": {}},
                    "userdoc": {"methods": {}}
                }
            }
        }"#;
        let ir = parse_artifact("NoNs", json).unwrap();
        assert!(ir.natspec.is_none());
    }

    // ── fallback handling ───────────────────────────────────────────────

    #[test]
    fn parses_fallback() {
        let json = r#"{
            "abi": [
                {"type": "fallback", "stateMutability": "nonpayable"},
                {"type": "receive", "stateMutability": "payable"}
            ]
        }"#;
        let ir = parse_artifact("FallbackTest", json).unwrap();
        assert!(ir.has_fallback);
        assert!(ir.has_receive);
    }

    // ── anonymous events ────────────────────────────────────────────────

    #[test]
    fn parses_anonymous_event() {
        let json = r#"{
            "abi": [{
                "type": "event",
                "name": "Debug",
                "inputs": [
                    {"name": "msg", "type": "string", "indexed": false, "internalType": "string", "components": []}
                ],
                "anonymous": true
            }]
        }"#;
        let ir = parse_artifact("AnonEvent", json).unwrap();
        assert_eq!(ir.events.len(), 1);
        assert!(ir.events[0].anonymous);
    }

    // ── state mutability variants ───────────────────────────────────────

    #[test]
    fn state_mutability_all_variants() {
        let json = r#"{
            "abi": [
                {"type": "function", "name": "pureF", "inputs": [], "outputs": [], "stateMutability": "pure"},
                {"type": "function", "name": "viewF", "inputs": [], "outputs": [], "stateMutability": "view"},
                {"type": "function", "name": "payF", "inputs": [], "outputs": [], "stateMutability": "payable"},
                {"type": "function", "name": "nonpayF", "inputs": [], "outputs": [], "stateMutability": "nonpayable"}
            ]
        }"#;
        let ir = parse_artifact("Mutability", json).unwrap();
        assert_eq!(ir.functions[0].state_mutability, StateMutability::Pure);
        assert_eq!(ir.functions[1].state_mutability, StateMutability::View);
        assert_eq!(ir.functions[2].state_mutability, StateMutability::Payable);
        assert_eq!(
            ir.functions[3].state_mutability,
            StateMutability::NonPayable
        );
    }

    #[test]
    fn missing_state_mutability_defaults_to_nonpayable() {
        let json = r#"{
            "abi": [{"type": "function", "name": "f", "inputs": [], "outputs": []}]
        }"#;
        let ir = parse_artifact("NoMut", json).unwrap();
        assert_eq!(
            ir.functions[0].state_mutability,
            StateMutability::NonPayable
        );
    }

    // ── error paths ────────────────────────────────────────────────────

    #[test]
    fn rejects_invalid_json() {
        assert!(parse_artifact("Bad", "not json").is_err());
    }

    #[test]
    fn rejects_json_without_abi() {
        assert!(parse_artifact("NoAbi", "{}").is_err());
    }

    #[test]
    fn empty_abi_produces_empty_ir() {
        let json = r#"{"abi": []}"#;
        let ir = parse_artifact("Empty", json).unwrap();
        assert!(ir.functions.is_empty());
        assert!(ir.events.is_empty());
        assert!(ir.errors.is_empty());
        assert!(ir.constructor.is_none());
    }

    #[test]
    fn tuple_with_no_components_errors() {
        assert!(parse_sol_type("tuple", &[]).is_err());
    }

    // ── bytesN edge cases ──────────────────────────────────────────────

    #[test]
    fn rejects_invalid_bytesn() {
        assert!(parse_sol_type("bytesfoo", &[]).is_err());
    }

    // ── canonical_type_str tuple array ──────────────────────────────────

    #[test]
    fn canonical_type_str_tuple_array() {
        let json = r#"{
            "abi": [{
                "type": "function",
                "name": "batchTransfer",
                "inputs": [{
                    "name": "transfers",
                    "type": "tuple[]",
                    "internalType": "struct Batch.Transfer[]",
                    "components": [
                        {"name": "to", "type": "address", "internalType": "address", "components": []},
                        {"name": "amount", "type": "uint256", "internalType": "uint256", "components": []}
                    ]
                }],
                "outputs": [],
                "stateMutability": "nonpayable"
            }],
            "metadata": {
                "output": {
                    "devdoc": {
                        "methods": {
                            "batchTransfer((address,uint256)[])": {
                                "params": {"transfers": "Array of transfers"}
                            }
                        }
                    },
                    "userdoc": {"methods": {}}
                }
            }
        }"#;
        let ir = parse_artifact("Batch", json).unwrap();
        let f = &ir.functions[0];
        let ns = f.natspec.as_ref().expect("should find natspec for tuple[]");
        assert_eq!(
            ns.params.get("transfers").map(|s| s.as_str()),
            Some("Array of transfers")
        );
    }

    // ── error NatSpec from devdoc ───────────────────────────────────────

    #[test]
    fn error_natspec_from_devdoc() {
        let json = r#"{
            "abi": [{
                "type": "error",
                "name": "InsufficientBalance",
                "inputs": [
                    {"name": "available", "type": "uint256", "internalType": "uint256", "components": []}
                ]
            }],
            "metadata": {
                "output": {
                    "devdoc": {
                        "errors": {
                            "InsufficientBalance(uint256)": {
                                "params": {"available": "The available balance"}
                            }
                        }
                    },
                    "userdoc": {"methods": {}}
                }
            }
        }"#;
        let ir = parse_artifact("ErrDoc", json).unwrap();
        let err = &ir.errors[0];
        let ns = err.natspec.as_ref().expect("should have error natspec");
        assert_eq!(
            ns.params.get("available").map(|s| s.as_str()),
            Some("The available balance")
        );
    }

    #[test]
    fn error_natspec_notice_from_userdoc() {
        let json = r#"{
            "abi": [{
                "type": "error",
                "name": "Unauthorized",
                "inputs": [
                    {"name": "account", "type": "address", "internalType": "address", "components": []}
                ]
            }],
            "metadata": {
                "output": {
                    "devdoc": {
                        "errors": {
                            "Unauthorized(address)": {
                                "details": "Raised when the caller is not allowed",
                                "params": {"account": "The unauthorized account"}
                            }
                        }
                    },
                    "userdoc": {
                        "errors": {
                            "Unauthorized(address)": {
                                "notice": "Caller is not authorized"
                            }
                        },
                        "methods": {}
                    }
                }
            }
        }"#;
        let ir = parse_artifact("ErrUserDoc", json).unwrap();
        let err = &ir.errors[0];
        let ns = err.natspec.as_ref().expect("should have error natspec");
        assert_eq!(ns.notice.as_deref(), Some("Caller is not authorized"));
        assert_eq!(
            ns.dev.as_deref(),
            Some("Raised when the caller is not allowed")
        );
        assert_eq!(
            ns.params.get("account").map(|s| s.as_str()),
            Some("The unauthorized account")
        );
    }

    // ── event NatSpec ───────────────────────────────────────────────────

    #[test]
    fn event_natspec_from_userdoc() {
        let json = r#"{
            "abi": [{
                "type": "event",
                "name": "Deposit",
                "inputs": [
                    {"name": "user", "type": "address", "indexed": true, "internalType": "address", "components": []}
                ],
                "anonymous": false
            }],
            "metadata": {
                "output": {
                    "devdoc": {"events": {}},
                    "userdoc": {
                        "events": {
                            "Deposit(address)": {"notice": "Emitted on deposit"}
                        },
                        "methods": {}
                    }
                }
            }
        }"#;
        let ir = parse_artifact("EvDoc", json).unwrap();
        let ev = &ir.events[0];
        let ns = ev.natspec.as_ref().expect("should have event natspec");
        assert_eq!(ns.notice.as_deref(), Some("Emitted on deposit"));
    }

    // ── parse_type_string public API ────────────────────────────────────

    #[test]
    fn parse_type_string_basic() {
        use crate::parser::parse_type_string;
        assert_eq!(parse_type_string("address").unwrap(), SolType::Address);
        assert_eq!(
            parse_type_string("uint256[]").unwrap(),
            SolType::Array(Box::new(SolType::Uint(256)))
        );
        assert!(parse_type_string("tuple").is_err()); // no components
    }

    // ── nested tuple ────────────────────────────────────────────────────

    #[test]
    #[cfg_attr(coverage_nightly, coverage(off))]
    fn parses_nested_tuple() {
        let inner = vec![RawParam {
            name: "x",
            ty: "uint256",
            internal_type: None,
            components: vec![],
            indexed: false,
        }];
        let comps = vec![RawParam {
            name: "inner",
            ty: "tuple",
            internal_type: Some("struct Foo.Inner"),
            components: inner,
            indexed: false,
        }];
        let ty = parse_sol_type("tuple", &comps).unwrap();
        let SolType::Tuple(fields) = &ty else {
            unreachable!()
        };
        assert_eq!(fields.len(), 1);
        let SolType::Tuple(inner_fields) = &fields[0].ty else {
            unreachable!()
        };
        assert_eq!(inner_fields.len(), 1);
        assert_eq!(inner_fields[0].name, "x");
    }

    // ── unknown ABI item types ──────────────────────────────────────────

    #[test]
    fn unknown_abi_item_type_skipped_gracefully() {
        let json = r#"{
            "abi": [
                {"type": "function", "name": "ok", "inputs": [], "outputs": [], "stateMutability": "view"},
                {"type": "somethingNew", "name": "future"}
            ]
        }"#;
        let ir = parse_artifact("Skip", json).unwrap();
        // The function should be parsed, the unknown type skipped
        assert_eq!(ir.functions.len(), 1);
        assert_eq!(ir.functions[0].name, "ok");
    }

    // ── NatSpec edge: devdoc with no details/params ─────────────────────

    #[test]
    fn natspec_devdoc_only_returns_populated() {
        let json = r#"{
            "abi": [{
                "type": "function",
                "name": "foo",
                "inputs": [{"name": "x", "type": "uint256", "internalType": "uint256", "components": []}],
                "outputs": [],
                "stateMutability": "view"
            }],
            "metadata": {
                "output": {
                    "devdoc": {
                        "methods": {
                            "foo(uint256)": {
                                "details": "Internal helper",
                                "returns": {"_0": "nothing"}
                            }
                        }
                    },
                    "userdoc": {"methods": {}}
                }
            }
        }"#;
        let ir = parse_artifact("DevDoc", json).unwrap();
        let f = &ir.functions[0];
        let ns = f.natspec.as_ref().expect("should have devdoc");
        assert!(ns.notice.is_none());
        assert_eq!(ns.dev.as_deref(), Some("Internal helper"));
        assert_eq!(ns.returns.get("_0").map(|s| s.as_str()), Some("nothing"));
    }

    // ── NatSpec absent for a function ───────────────────────────────────

    #[test]
    fn natspec_absent_when_no_docs() {
        let json = r#"{
            "abi": [{
                "type": "function",
                "name": "undocumented",
                "inputs": [],
                "outputs": [],
                "stateMutability": "view"
            }],
            "metadata": {
                "output": {
                    "devdoc": {"methods": {}},
                    "userdoc": {"methods": {}}
                }
            }
        }"#;
        let ir = parse_artifact("NoDocs", json).unwrap();
        assert!(ir.functions[0].natspec.is_none());
    }
}
