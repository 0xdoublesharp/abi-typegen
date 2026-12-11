use alloy_dyn_abi::{DynSolType, DynSolValue, EventExt, FunctionExt, JsonAbiExt, Specifier};
use alloy_json_abi::{JsonAbi, parser::TypeSpecifier};
use alloy_primitives::{Address, B256, Function, I256, U256};
use serde_json::Value as Json;
use std::{
    collections::VecDeque,
    fmt::Write,
    sync::{Arc, RwLock},
};

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Value {
    Bool(bool),
    Word(B256),
    Bytes(Vec<u8>),
    Seq(Vec<Value>),
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("{0}")]
    Invalid(String),
}
type Result<T> = std::result::Result<T, Error>;
fn err(message: impl ToString) -> Error {
    Error::Invalid(message.to_string())
}

const MAX_DEPTH: usize = 64;

// Generated bridges pass the original ABI and canonical signatures. Alloy uses
// the literal parameter spelling to compute selectors, even inside tuples.
fn normalize_params(params: &mut Json, depth: usize) -> Result<()> {
    for param in params
        .as_array_mut()
        .ok_or_else(|| err("expected ABI parameter array"))?
    {
        let Some(Json::String(ty)) = param.get_mut("type") else {
            return Err(err("expected ABI parameter type"));
        };
        let spec = TypeSpecifier::parse(ty).map_err(err)?;
        let depth = depth + spec.sizes.len();
        if depth > MAX_DEPTH {
            return Err(err("ABI nesting exceeds 64"));
        }
        // The parsed stem expands integer aliases and the parsed sizes drop
        // leading zeros. Keep tuple components in the JSON ABI representation.
        let Some(root) = spec.stem.as_root() else {
            // Inline tuple syntax is an Alloy extension, not a JSON ABI tuple.
            continue;
        };
        let tuple = root.span() == "tuple";
        let stem = if tuple {
            "tuple".into()
        } else {
            root.resolve().map_err(err)?.sol_type_name()
        };
        let sizes = spec.sizes;
        ty.clear();
        ty.push_str(&stem);
        for size in sizes {
            match size {
                Some(n) => write!(ty, "[{n}]").expect("writing to a String is infallible"),
                None => ty.push_str("[]"),
            }
        }
        if tuple {
            let components = param
                .get_mut("components")
                .filter(|fields| fields.as_array().is_some_and(|fields| !fields.is_empty()))
                .ok_or_else(|| err("tuple has no components"))?;
            normalize_params(components, depth + 1)?;
        }
    }
    Ok(())
}

fn parse_abi(source: &str) -> Result<JsonAbi> {
    let mut abi: Json = serde_json::from_str(source).map_err(err)?;
    for item in abi
        .as_array_mut()
        .ok_or_else(|| err("expected ABI array"))?
    {
        let item = item
            .as_object_mut()
            .ok_or_else(|| err("expected ABI item"))?;
        match item.get("type").and_then(Json::as_str) {
            Some("function") => {
                normalize_params(
                    item.entry("outputs").or_insert_with(|| Json::Array(vec![])),
                    0,
                )?;
            }
            Some("event") => {
                item.entry("anonymous").or_insert(Json::Bool(false));
            }
            Some("error" | "constructor") => {}
            _ => continue,
        }
        normalize_params(
            item.entry("inputs").or_insert_with(|| Json::Array(vec![])),
            0,
        )?;
    }
    serde_json::from_value(abi).map_err(err)
}

// Native clients often alternate between a few contracts. Keep owned keys
// under a shared byte budget, with FIFO eviction so hits only need a read lock.
const MAX_CACHED_ABIS: usize = 4;
const MAX_CACHED_ABI_BYTES: usize = 256 * 1024;
type AbiCache = RwLock<VecDeque<(String, Arc<JsonAbi>)>>;
static ABIS: AbiCache = RwLock::new(VecDeque::new());

fn parse_cached(source: &str, cache: &AbiCache) -> Result<Arc<JsonAbi>> {
    if source.len() > MAX_CACHED_ABI_BYTES {
        return parse_abi(source).map(Arc::new);
    }
    if let Ok(entries) = cache.read()
        && let Some((_, abi)) = entries.iter().find(|(key, _)| key == source)
    {
        return Ok(Arc::clone(abi));
    }
    let abi = Arc::new(parse_abi(source)?);
    if let Ok(mut entries) = cache.write() {
        // Another thread may have inserted the same ABI while we parsed it.
        if let Some((_, existing)) = entries.iter().find(|(key, _)| key == source) {
            return Ok(Arc::clone(existing));
        }
        let mut bytes = source.len() + entries.iter().map(|(key, _)| key.len()).sum::<usize>();
        while entries.len() >= MAX_CACHED_ABIS || bytes > MAX_CACHED_ABI_BYTES {
            let Some((key, _)) = entries.pop_front() else {
                break;
            };
            bytes -= key.len();
        }
        entries.push_back((source.to_owned(), Arc::clone(&abi)));
    }
    Ok(abi)
}

fn parse(source: &str) -> Result<Arc<JsonAbi>> {
    parse_cached(source, &ABIS)
}

fn item_name(signature: &str) -> &str {
    signature
        .split_once('(')
        .map_or(signature, |(name, _)| name)
}

fn function<'a>(abi: &'a JsonAbi, signature: &str) -> Result<&'a alloy_json_abi::Function> {
    abi.function(item_name(signature))
        .into_iter()
        .flatten()
        .find(|f| f.signature() == signature)
        .ok_or_else(|| err("unknown function signature"))
}

fn convert(ty: &DynSolType, value: &Value, depth: usize) -> Result<DynSolValue> {
    if depth > MAX_DEPTH {
        return Err(err("ABI nesting exceeds 64"));
    }
    Ok(match (ty, value) {
        (DynSolType::Bool, Value::Bool(x)) => DynSolValue::Bool(*x),
        (DynSolType::Uint(bits), Value::Word(x)) => {
            let n = U256::from_be_bytes(x.0);
            if n.bit_len() > *bits {
                return Err(err("unsigned integer out of range"));
            }
            DynSolValue::Uint(n, *bits)
        }
        (DynSolType::Int(bits), Value::Word(x)) => {
            let n = I256::from_raw(U256::from_be_bytes(x.0));
            if *bits < 256
                && (n < -(I256::ONE << (*bits - 1)) || n > (I256::ONE << (*bits - 1)) - I256::ONE)
            {
                return Err(err("signed integer out of range"));
            }
            DynSolValue::Int(n, *bits)
        }
        (DynSolType::Address, Value::Word(x)) => {
            if x[..12].iter().any(|b| *b != 0) {
                return Err(err("address exceeds 20 bytes"));
            }
            DynSolValue::Address(Address::from_slice(&x[12..]))
        }
        (DynSolType::FixedBytes(n), Value::Bytes(x)) if x.len() == *n => {
            let mut word = B256::ZERO;
            word[..*n].copy_from_slice(x);
            DynSolValue::FixedBytes(word, *n)
        }
        (DynSolType::Function, Value::Bytes(x)) if x.len() == 24 => {
            DynSolValue::Function(Function::from_slice(x))
        }
        (DynSolType::Bytes, Value::Bytes(x)) => DynSolValue::Bytes(x.clone()),
        (DynSolType::String, Value::Bytes(x)) => {
            DynSolValue::String(String::from_utf8(x.clone()).map_err(err)?)
        }
        (DynSolType::Array(inner), Value::Seq(xs)) => DynSolValue::Array(
            xs.iter()
                .map(|x| convert(inner, x, depth + 1))
                .collect::<Result<_>>()?,
        ),
        (DynSolType::FixedArray(inner, n), Value::Seq(xs)) if xs.len() == *n => {
            DynSolValue::FixedArray(
                xs.iter()
                    .map(|x| convert(inner, x, depth + 1))
                    .collect::<Result<_>>()?,
            )
        }
        (DynSolType::Tuple(types), Value::Seq(xs)) if xs.len() == types.len() => {
            DynSolValue::Tuple(
                types
                    .iter()
                    .zip(xs)
                    .map(|(t, x)| convert(t, x, depth + 1))
                    .collect::<Result<_>>()?,
            )
        }
        _ => return Err(err(format!("value does not match {}", ty.sol_type_name()))),
    })
}
fn from_sol(value: DynSolValue) -> Value {
    match value {
        DynSolValue::Bool(x) => Value::Bool(x),
        DynSolValue::Int(x, _) => Value::Word(B256::from(x.into_raw().to_be_bytes())),
        DynSolValue::Uint(x, _) => Value::Word(B256::from(x.to_be_bytes())),
        DynSolValue::Address(x) => Value::Word(x.into_word()),
        DynSolValue::FixedBytes(x, n) => Value::Bytes(x[..n].to_vec()),
        DynSolValue::Function(x) => Value::Bytes(x.as_slice().to_vec()),
        DynSolValue::Bytes(x) => Value::Bytes(x),
        DynSolValue::String(x) => Value::Bytes(x.into_bytes()),
        DynSolValue::Array(xs) | DynSolValue::FixedArray(xs) | DynSolValue::Tuple(xs) => {
            Value::Seq(xs.into_iter().map(from_sol).collect())
        }
    }
}

// Alloy preserves the full word for narrow integers and fixed bytes. Re-encoding
// those values therefore preserves invalid widths or padding instead of rejecting them.
fn validate_decoded(values: &[DynSolValue]) -> Result<()> {
    for value in values {
        match value {
            DynSolValue::Uint(n, bits) => {
                if n.bit_len() > *bits {
                    return Err(err("unsigned integer out of range"));
                }
            }
            DynSolValue::Int(n, bits) => {
                if *bits < 256
                    && (*n < -(I256::ONE << (*bits - 1))
                        || *n > (I256::ONE << (*bits - 1)) - I256::ONE)
                {
                    return Err(err("signed integer out of range"));
                }
            }
            DynSolValue::FixedBytes(word, size) => {
                if word[*size..].iter().any(|byte| *byte != 0) {
                    return Err(err("nonzero fixed bytes padding"));
                }
            }
            DynSolValue::Array(values)
            | DynSolValue::FixedArray(values)
            | DynSolValue::Tuple(values) => validate_decoded(values)?,
            DynSolValue::Bool(_)
            | DynSolValue::Address(_)
            | DynSolValue::Function(_)
            | DynSolValue::Bytes(_)
            | DynSolValue::String(_) => {}
        }
    }
    Ok(())
}
pub(crate) fn encode(abi: &str, signature: &str, args: &[Value]) -> Result<Vec<u8>> {
    let abi = parse(abi)?;
    let function = function(&abi, signature)?;
    if args.len() != function.inputs.len() {
        return Err(err("argument count mismatch"));
    }
    let values = function
        .inputs
        .iter()
        .zip(args)
        .map(|(p, v)| convert(&p.resolve().map_err(err)?, v, 0))
        .collect::<Result<Vec<_>>>()?;
    function.abi_encode_input(&values).map_err(err)
}
pub(crate) fn decode(abi: &str, signature: &str, bytes: &[u8]) -> Result<Value> {
    let abi = parse(abi)?;
    let f = function(&abi, signature)?;
    let values = f.abi_decode_output(bytes).map_err(err)?;
    validate_decoded(&values)?;
    // Reject invalid padding, integer widths, booleans, offsets and trailing data.
    if f.abi_encode_output(&values).map_err(err)? != bytes {
        return Err(err("noncanonical ABI return data"));
    }
    Ok(Value::Seq(values.into_iter().map(from_sol).collect()))
}
pub(crate) fn decode_error(abi: &str, signature: &str, bytes: &[u8]) -> Result<Value> {
    let abi = parse(abi)?;
    let e = abi
        .error(item_name(signature))
        .into_iter()
        .flatten()
        .find(|e| e.signature() == signature)
        .ok_or_else(|| err("unknown error signature"))?;
    if bytes.get(..4) != Some(e.selector().as_slice()) {
        return Err(err("error selector mismatch"));
    }
    let values = e.abi_decode_input(&bytes[4..]).map_err(err)?;
    validate_decoded(&values)?;
    if e.abi_encode_input(&values).map_err(err)? != bytes {
        return Err(err("noncanonical ABI error data"));
    }
    Ok(Value::Seq(values.into_iter().map(from_sol).collect()))
}
pub(crate) fn decode_event(
    abi: &str,
    signature: &str,
    topics: &[B256],
    bytes: &[u8],
) -> Result<Value> {
    let abi = parse(abi)?;
    let event = abi
        .event(item_name(signature))
        .into_iter()
        .flatten()
        .find(|e| e.signature() == signature)
        .ok_or_else(|| err("unknown event signature"))?;
    let decoded = event
        .decode_log_parts(topics.iter().copied(), bytes)
        .map_err(err)?;
    validate_decoded(&decoded.indexed)?;
    validate_decoded(&decoded.body)?;
    let encoded = decoded.encode_log_data();
    if encoded.data.as_ref() != bytes || encoded.topics() != topics {
        return Err(err("noncanonical ABI event data"));
    }
    let mut indexed = decoded.indexed.into_iter();
    let mut body = decoded.body.into_iter();
    let mut values = Vec::with_capacity(event.inputs.len());
    for param in &event.inputs {
        let value = if param.indexed {
            indexed.next()
        } else {
            body.next()
        }
        .ok_or_else(|| err("missing event field"))?;
        values.push(from_sol(value));
    }
    Ok(Value::Seq(values))
}

pub(crate) fn encode_constructor(abi: &str, bytecode: &[u8], args: &[Value]) -> Result<Vec<u8>> {
    if bytecode.is_empty() {
        return Err(err("deployment bytecode is empty"));
    }
    let abi = parse(abi)?;
    let encoded = if let Some(constructor) = abi.constructor() {
        if args.len() != constructor.inputs.len() {
            return Err(err("constructor argument count mismatch"));
        }
        let values = constructor
            .inputs
            .iter()
            .zip(args)
            .map(|(p, v)| convert(&p.resolve().map_err(err)?, v, 0))
            .collect::<Result<Vec<_>>>()?;
        constructor.abi_encode_input(&values).map_err(err)?
    } else if !args.is_empty() {
        return Err(err("contract has no constructor arguments"));
    } else {
        Vec::new()
    };
    Ok([bytecode, &encoded].concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_reuses_alternating_contracts_within_count_and_byte_limits() {
        let cache = AbiCache::default();
        let a = "[]";
        let b = r#"[{"type":"constructor"}]"#;
        let first = parse_cached(a, &cache).expect("first");
        let second = parse_cached(b, &cache).expect("second");
        for _ in 0..8 {
            assert!(Arc::ptr_eq(
                &first,
                &parse_cached(a, &cache).expect("reuse first")
            ));
            assert!(Arc::ptr_eq(
                &second,
                &parse_cached(b, &cache).expect("reuse second")
            ));
        }
        for padding in 1..MAX_CACHED_ABIS {
            parse_cached(&(" ".repeat(padding) + a), &cache).expect("extra ABI");
        }
        {
            let entries = cache.read().expect("read cache");
            assert_eq!(entries.len(), MAX_CACHED_ABIS);
            assert_eq!(entries[0].0, b);
        }
        let large = " ".repeat(MAX_CACHED_ABI_BYTES - a.len()) + a;
        let parsed = parse_cached(&large, &cache).expect("large ABI");
        assert_eq!(cache.read().expect("read cache").len(), 1);
        assert!(Arc::ptr_eq(
            &parsed,
            &parse_cached(&large, &cache).expect("reuse large")
        ));
        assert!(!Arc::ptr_eq(
            &first,
            &parse_cached(a, &cache).expect("evicted ABI")
        ));
    }

    #[test]
    fn cache_reuses_equal_content_and_skips_invalid_or_oversized_inputs() {
        let cache = AbiCache::default();
        let mut source = "[]".to_owned();
        let first = parse_cached(&source, &cache).expect("initial ABI");
        source.insert_str(1, r#"{"type":"constructor"}"#);
        let next = parse_cached(&source, &cache).expect("updated ABI");
        assert!(first.constructor().is_none());
        assert!(next.constructor().is_some());
        assert!(parse_cached("invalid", &cache).is_err());
        assert!(
            parse_cached(
                r#"[{"type":"event","name":"Bad","inputs":[{"type":"uint7"}]}]"#,
                &cache
            )
            .is_err()
        );
        let oversized = " ".repeat(MAX_CACHED_ABI_BYTES) + "[]";
        assert!(
            parse_cached(&oversized, &cache)
                .expect("uncached ABI")
                .is_empty()
        );
        let copy = parse_cached(&source.clone(), &cache).expect("same ABI from another buffer");
        assert!(Arc::ptr_eq(&next, &copy));
    }
}
