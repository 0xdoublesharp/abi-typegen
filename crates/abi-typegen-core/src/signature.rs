//! Canonical ABI signatures, function selectors, and event topics.

use crate::types::{AbiError, AbiEvent, AbiFunction, SolType};
use alloy_primitives::{B256, FixedBytes, keccak256};
use std::fmt::Write;

impl SolType {
    /// Returns the canonical ABI type string used in signatures.
    ///
    /// Tuples expand to their component types, e.g. `(uint256,address)[]`.
    pub fn canonical(&self) -> String {
        let mut out = String::new();
        self.push_canonical(&mut out);
        out
    }

    // Render nested types into one buffer, including inside function signatures.
    fn push_canonical(&self, out: &mut String) {
        match self {
            SolType::Uint(bits) => write!(out, "uint{bits}").expect("writing to String"),
            SolType::Int(bits) => write!(out, "int{bits}").expect("writing to String"),
            SolType::Bool => out.push_str("bool"),
            SolType::Address => out.push_str("address"),
            SolType::Bytes => out.push_str("bytes"),
            SolType::BytesN(size) => write!(out, "bytes{size}").expect("writing to String"),
            SolType::StringType => out.push_str("string"),
            SolType::Array(inner) => {
                inner.push_canonical(out);
                out.push_str("[]");
            }
            SolType::FixedArray(inner, size) => {
                inner.push_canonical(out);
                write!(out, "[{size}]").expect("writing to String");
            }
            SolType::Tuple(components) => {
                push_types(out, components.iter().map(|component| &component.ty));
            }
        }
    }
}

fn push_types<'a>(out: &mut String, types: impl IntoIterator<Item = &'a SolType>) {
    out.push('(');
    for (index, ty) in types.into_iter().enumerate() {
        if index != 0 {
            out.push(',');
        }
        ty.push_canonical(out);
    }
    out.push(')');
}

pub(crate) fn signature<'a>(name: &str, types: impl IntoIterator<Item = &'a SolType>) -> String {
    let mut out = String::from(name);
    push_types(&mut out, types);
    out
}

fn selector(signature: &str) -> FixedBytes<4> {
    let hash = keccak256(signature.as_bytes());
    FixedBytes::from_slice(&hash[..4])
}

impl AbiFunction {
    /// Returns the canonical signature, e.g. `transfer(address,uint256)`.
    pub fn signature(&self) -> String {
        signature(&self.name, self.inputs.iter().map(|param| &param.ty))
    }

    /// Returns the 4-byte function selector.
    pub fn selector(&self) -> FixedBytes<4> {
        selector(&self.signature())
    }
}

impl AbiEvent {
    /// Returns the canonical signature, e.g. `Transfer(address,address,uint256)`.
    pub fn signature(&self) -> String {
        signature(&self.name, self.inputs.iter().map(|param| &param.ty))
    }

    /// Returns the keccak-256 hash of the signature.
    ///
    /// Non-anonymous events log this as topic 0. Anonymous events do not log
    /// it, so callers should not match logs against it.
    pub fn topic0(&self) -> B256 {
        keccak256(self.signature().as_bytes())
    }
}

impl AbiError {
    /// Returns the canonical signature, e.g. `Unauthorized(address)`.
    pub fn signature(&self) -> String {
        signature(&self.name, self.inputs.iter().map(|param| &param.ty))
    }

    /// Returns the 4-byte error selector.
    pub fn selector(&self) -> FixedBytes<4> {
        selector(&self.signature())
    }
}

#[cfg(test)]
mod tests {
    use crate::types::{AbiEventParam, AbiParam, StateMutability, TupleComponent};

    use super::*;

    fn param(ty: SolType) -> AbiParam {
        AbiParam {
            name: String::new(),
            ty,
            internal_type: None,
        }
    }

    fn function(name: &str, inputs: Vec<SolType>) -> AbiFunction {
        AbiFunction {
            name: name.to_string(),
            inputs: inputs.into_iter().map(param).collect(),
            outputs: vec![],
            state_mutability: StateMutability::NonPayable,
            natspec: None,
        }
    }

    #[test]
    fn function_selector_matches_erc20_transfer() {
        let transfer = function("transfer", vec![SolType::Address, SolType::Uint(256)]);
        assert_eq!(transfer.signature(), "transfer(address,uint256)");
        assert_eq!(transfer.selector().to_string(), "0xa9059cbb");
    }

    #[test]
    fn attestations_uint16_is_distinct_from_the_diesis_bytes32_signature() {
        let f = function("attestations", vec![SolType::BytesN(32), SolType::Uint(16)]);
        assert_eq!(f.signature(), "attestations(bytes32,uint16)");
        assert_eq!(f.selector().to_string(), "0x8bdb5e22");
    }

    #[test]
    fn event_topic_matches_erc20_transfer() {
        let event = AbiEvent {
            name: "Transfer".to_string(),
            inputs: [SolType::Address, SolType::Address, SolType::Uint(256)]
                .into_iter()
                .map(|ty| AbiEventParam {
                    name: String::new(),
                    ty,
                    indexed: false,
                    internal_type: None,
                })
                .collect(),
            anonymous: false,
            natspec: None,
        };
        assert_eq!(
            event.topic0().to_string(),
            "0xddf252ad1be2c89b69c2b068fc378daa952ba7f163c4a11628f55a4df523b3ef"
        );
    }

    #[test]
    fn error_selector_matches_solidity_error_string() {
        let error = AbiError {
            name: "Error".to_string(),
            inputs: vec![param(SolType::StringType)],
            natspec: None,
        };
        assert_eq!(error.selector().to_string(), "0x08c379a0");
    }

    #[test]
    fn tuple_arrays_expand_components() {
        let tuple = SolType::Tuple(vec![
            TupleComponent {
                name: "shares".to_string(),
                ty: SolType::Uint(256),
                internal_type: None,
            },
            TupleComponent {
                name: "tags".to_string(),
                ty: SolType::FixedArray(Box::new(SolType::BytesN(32)), 2),
                internal_type: None,
            },
        ]);
        let f = function(
            "deposit",
            vec![SolType::Array(Box::new(tuple)), SolType::Bool],
        );
        assert_eq!(f.signature(), "deposit((uint256,bytes32[2])[],bool)");
    }
}
