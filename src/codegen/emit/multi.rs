//! Merge complete Rust declarations, retaining each target's own type and
//! wrapper context until after emission. In particular, two equal-looking
//! records in the IR may use different typedefs in their bitfield accessors.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write;
use std::hash::Hash;
use std::mem;

use super::super::{Generated, parse};
use super::{Abi, Emitter, Options, target::target_cfg};

mod report;

type Unit = (parse::Parsed, Options);

// Keep first-declaration order, independent of the hash seed. The key
// includes the ABI for symbols and all layout assertions for types.
struct Groups<T>(HashMap<T, (usize, Vec<usize>)>);

impl<T: Eq + Hash> Groups<T> {
    fn new() -> Self {
        Self(HashMap::new())
    }

    fn add(&mut self, target: usize, value: T) {
        let pos = self.0.len();
        let (_, indices) = self.0.entry(value).or_insert_with(|| (pos, Vec::new()));
        if indices.last() != Some(&target) {
            indices.push(target);
        }
    }

    fn ordered(self) -> impl Iterator<Item = (T, Vec<usize>)> {
        let mut items: Vec<_> = self.0.into_iter().collect();
        items.sort_unstable_by_key(|(_, (index, _))| *index);
        items.into_iter().map(|(key, (_, targets))| (key, targets))
    }
}

struct Selection {
    names: Vec<String>,
    conditions: Vec<String>,
}

impl Selection {
    fn new(units: &[Unit]) -> Result<Self, parse::Error> {
        let mut names = Vec::new();
        let mut sets: Vec<BTreeMap<&str, &str>> = Vec::new();
        let mut conditions = Vec::new();
        let cfgs = units
            .iter()
            .map(|(parsed, _)| {
                let triple = parsed.target.as_deref().ok_or_else(|| {
                    parse::Error::Parse("cannot merge a target without a triple".into())
                })?;
                Ok((triple, target_cfg(triple, parsed.pointer_width)))
            })
            .collect::<Result<Vec<_>, parse::Error>>()?;
        for (triple, cfg) in &cfgs {
            let set: BTreeMap<_, _> = cfg.iter().filter_map(|v| v.split_once(" = ")).collect();
            if !set.contains_key("target_arch") || !set.contains_key("target_os") {
                return Err(parse::Error::Parse(format!(
                    "cannot identify architecture and OS for target `{triple}`"
                )));
            }
            // A narrower selector can also match a broader one, e.g. linux
            // and linux-gnu. Reject them before any probes or file writes.
            for (i, other) in sets.iter().enumerate() {
                if !set
                    .iter()
                    .any(|(k, v)| other.get(k).is_some_and(|w| w != v))
                {
                    return Err(parse::Error::Parse(format!(
                        "overlapping target conditions for `{}` and `{triple}`",
                        names[i]
                    )));
                }
            }
            sets.push(set);
            names.push((*triple).to_owned());
            conditions.push(format!("all({})", cfg.join(", ")));
        }
        Ok(Self { names, conditions })
    }

    fn condition(&self, indices: &[usize]) -> Option<String> {
        if indices.len() == self.names.len() {
            None
        } else if let [i] = indices {
            Some(self.conditions[*i].clone())
        } else {
            Some(format!(
                "any({})",
                indices
                    .iter()
                    .map(|&i| self.conditions[i].as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        }
    }
}

pub(in crate::codegen) fn generate(
    mut units: Vec<Unit>,
    probe: Option<bool>,
) -> Result<Generated, parse::Error> {
    let selection = Selection::new(&units)?;
    let mut headers = BTreeSet::new();
    let mut warnings = Vec::new();
    let mut items = Groups::new();
    let mut symbols = Groups::new();
    let mut comments = Vec::new();

    for (i, (parsed, opts)) in units.iter_mut().enumerate() {
        parsed.prepare(opts, probe);
        for comment in &opts.comment {
            if !comments.contains(comment) {
                comments.push(comment.clone());
            }
        }
        headers.extend(mem::take(&mut parsed.headers));
        let header = &parsed.header;
        let mut e = Emitter::new(header);
        for item in &header.items {
            e.declaration(item);
            if !e.out.is_empty() {
                items.add(i, mem::take(&mut e.out));
            }
        }
        for symbol in e.symbols(header, opts) {
            symbols.add(i, symbol);
        }
        e.owned_names(header, opts);
        for render in [
            Emitter::open_default,
            Emitter::macro_fns,
            Emitter::wrappers,
            Emitter::owned,
            Emitter::objects,
        ] {
            render(&mut e, header, opts);
            if !e.out.is_empty() {
                items.add(i, mem::take(&mut e.out));
            }
        }
        warnings.extend(
            parsed
                .warnings
                .drain(..)
                .chain(e.warnings)
                .map(|w| format!("[{}] {w}", selection.names[i])),
        );
    }

    let differences = report::differences(&selection.names, &units);
    let (first, opts) = &mut units[0];
    opts.comment = comments;
    let mut output = Emitter::new(&first.header);
    output.preamble(opts);
    let out = &mut output.out;
    // Scope the custom fullrust check-cfg value to this generated module,
    // including for include! inside a crate compiled by stock Rust.
    let custom = selection.names.iter().any(|n| n == parse::FULLRUST);
    if custom {
        out.push_str("\n#[allow(unexpected_cfgs)]\nmod __dlsym_targets {\n");
    }
    let targets = selection.names.join(", ");
    let _ = writeln!(
        out,
        "\n#[cfg(not(any({})))]\n::core::compile_error!({:?});",
        selection.conditions.join(", "),
        format!("no matching dlsym bindings, generated for {targets}")
    );

    // A record may emit several Rust items (impl blocks, assertions,
    // constants). Apply the condition to every one, without parsing Rust
    // text or moving the declarations into different privacy scopes.
    let mut variants = BTreeMap::<Vec<usize>, String>::new();
    for (text, indices) in items.ordered() {
        if indices.len() == selection.names.len() {
            out.push_str(&text);
        } else {
            variants.entry(indices).or_default().push_str(&text);
        }
    }
    if !variants.is_empty() {
        out.push_str("\nmacro_rules! __dlsym_items {\n    ($condition:meta; $($item:item)*) => { $(#[cfg($condition)] $item)* };\n}\n");
        for (indices, text) in variants {
            let condition = selection.condition(&indices).unwrap();
            let _ = writeln!(out, "\n__dlsym_items! {{ {condition};\n{text}\n}}");
        }
    }
    let symbols: Vec<(Abi, String)> = symbols
        .ordered()
        .map(|((abi, mut text), indices)| {
            if let Some(condition) = selection.condition(&indices) {
                text.insert_str(0, &format!("            #[cfg({condition})]\n"));
            }
            (abi, text)
        })
        .collect();
    output.library(symbols, opts);
    if custom {
        output
            .out
            .push_str("}\npub use self::__dlsym_targets::*;\n");
    }
    Ok(Generated {
        struct_name: opts.struct_name.clone(),
        code: output.out,
        differences,
        warnings,
        headers: headers.into_iter().collect(),
    })
}
