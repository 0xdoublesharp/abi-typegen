use crate::type_mapper::overload_suffix;
use abi_typegen_core::types::{AbiEvent, AbiFunction, AbiParam, SolType, TupleComponent};
use std::collections::{HashMap, HashSet};

const OBJECT_MEMBERS: &[&str] = &[
    "__defineGetter__",
    "__defineSetter__",
    "__lookupGetter__",
    "__lookupSetter__",
    "__proto__",
    "constructor",
    "hasOwnProperty",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toLocaleString",
    "toString",
    "valueOf",
];

/// The SDK resolves its own properties before ABI methods, including on
/// contracts with no events. Aliases must avoid those names too (e.g. an
/// overloaded `get(address)` would otherwise replace ethers v6's `getAddress`).
pub(super) fn method_names(functions: &[AbiFunction], sdk_members: &[&str]) -> Vec<String> {
    let reserved = |name: &str| {
        name == "then" || OBJECT_MEMBERS.contains(&name) || sdk_members.contains(&name)
    };
    let mut counts = HashMap::new();
    let mut used: HashSet<String> = functions.iter().map(|f| f.name.clone()).collect();
    for function in functions {
        *counts.entry(function.name.as_str()).or_insert(0) += 1;
    }
    functions
        .iter()
        .map(|function| {
            if counts[function.name.as_str()] == 1 && !reserved(&function.name) {
                return function.name.clone();
            }
            let base = if counts[function.name.as_str()] > 1 {
                format!("{}{}", function.name, overload_suffix(&function.inputs))
            } else {
                format!("{}Fn", function.name)
            };
            let mut candidate = base.clone();
            let mut suffix = 2;
            while reserved(&candidate) || !used.insert(candidate.clone()) {
                candidate = format!("{base}_{suffix}");
                suffix += 1;
            }
            candidate
        })
        .collect()
}

/// Ethers v5 omits ambiguous bare filter names and v6 throws on lookup.
/// Both expose each overload under its canonical signature.
pub(super) fn event_filters(events: &[AbiEvent], render: fn(&AbiEvent, &str) -> String) -> String {
    if events.is_empty() {
        return String::new();
    }
    let overloaded = super::overloaded_event_names(events);
    let mut emitted = HashSet::new();
    let mut out = String::from("  filters: {\n");
    for event in events {
        let key = if overloaded.contains(event.name.as_str()) {
            serde_json::to_string(&event.signature())
                .expect("event signatures serialize as JSON strings")
                .into()
        } else {
            std::borrow::Cow::Borrowed(event.name.as_str())
        };
        if !emitted.contains(&key) {
            out.push_str(&render(event, &key));
            emitted.insert(key);
        }
    }
    out.push_str("  };\n");
    out
}

/// Returns whether a tuple output type renders as an intersection (`[...] & { ... }`)
/// and therefore needs parentheses when wrapped in `[]`.
fn tuple_output_is_intersection(ty: &SolType) -> bool {
    match ty {
        SolType::Tuple(components) => components
            .iter()
            .any(|c| !c.name.is_empty() && !is_tuple_property_name(&c.name)),
        SolType::Uint(_)
        | SolType::Int(_)
        | SolType::Bool
        | SolType::Address
        | SolType::Bytes
        | SolType::BytesN(_)
        | SolType::StringType
        | SolType::Array(_)
        | SolType::FixedArray(_, _) => false,
    }
}

/// Returns whether `name` collides with a property inherited from `Array.prototype`
/// or `Object.prototype` on an ethers tuple `Result`.
fn is_tuple_property_name(name: &str) -> bool {
    OBJECT_MEMBERS.contains(&name)
        || matches!(
            name,
            "length"
                | "at"
                | "fill"
                | "copyWithin"
                | "pop"
                | "push"
                | "concat"
                | "join"
                | "reverse"
                | "shift"
                | "slice"
                | "sort"
                | "splice"
                | "unshift"
                | "indexOf"
                | "lastIndexOf"
                | "every"
                | "some"
                | "forEach"
                | "map"
                | "filter"
                | "reduce"
                | "reduceRight"
                | "find"
                | "findIndex"
                | "findLast"
                | "findLastIndex"
                | "entries"
                | "keys"
                | "values"
                | "includes"
                | "flatMap"
                | "flat"
                | "toReversed"
                | "toSorted"
                | "toSpliced"
                | "with"
        )
}

/// Name for the trailing overrides parameter that no ABI input already uses.
pub(super) fn overrides_param_name(names: &[String]) -> String {
    let mut name = "overrides".to_string();
    while names.contains(&name) {
        name.insert(0, '_');
    }
    name
}

/// The ethers tuple coder accepts objects only if every component has a
/// unique name. Its duplicate-name check also sees Object.prototype members.
pub(super) fn tuple_input_type(
    components: &[TupleComponent],
    render: fn(&SolType) -> String,
) -> String {
    let mut names = HashSet::new();
    let positional = components.iter().any(|c| {
        c.name.is_empty() || OBJECT_MEMBERS.contains(&c.name.as_str()) || !names.insert(&c.name)
    });
    if positional {
        let items = components.iter().map(|c| render(&c.ty)).collect::<Vec<_>>();
        format!("[{}]", items.join(", "))
    } else {
        let fields = components
            .iter()
            .map(|c| format!("{}: {}", c.name, render(&c.ty)))
            .collect::<Vec<_>>();
        format!("{{ {} }}", fields.join("; "))
    }
}

/// Render each result exactly once, including in multi-output calls.
pub(super) fn read_result_type(outputs: &[AbiParam], render: fn(&SolType) -> String) -> String {
    let result = match outputs {
        [] => "void".into(),
        [only] => render(&only.ty),
        many => render_tuple_output_type(many.iter().map(|p| (p.name.as_str(), render(&p.ty)))),
    };
    format!("Promise<{result}>")
}

pub(super) fn render_tuple_output_type<'a>(
    items: impl IntoIterator<Item = (&'a str, String)>,
) -> String {
    let items: Vec<_> = items.into_iter().collect();
    let mut counts = HashMap::new();
    let mut tuple = String::from("[");
    for (index, (name, ty)) in items.iter().enumerate() {
        if index > 0 {
            tuple.push_str(", ");
        }
        tuple.push_str(ty);
        *counts.entry(*name).or_insert(0) += 1;
    }
    tuple.push(']');

    // Avoid recursively doubling the text of nested named results. Refer to
    // the positional types once the tuple gets large.
    let compact = tuple.len() > 4096;
    let mut fields = Vec::new();
    for (index, (name, ty)) in items.iter().enumerate() {
        if name.is_empty() || is_tuple_property_name(name) || counts[name] != 1 {
            continue;
        }
        fields.push(if compact {
            format!("{name}: T[{index}]")
        } else {
            format!("{name}: {ty}")
        });
    }
    if fields.is_empty() {
        return tuple;
    }
    let fields = fields.join("; ");
    if compact {
        format!("({tuple} extends infer T extends unknown[] ? T & {{ {fields} }} : never)")
    } else {
        format!("{tuple} & {{ {fields} }}")
    }
}

pub(super) fn render_array_type(inner_sol: &SolType, inner: &str) -> String {
    if tuple_output_is_intersection(inner_sol) {
        format!("({inner})[]")
    } else {
        format!("{inner}[]")
    }
}
