//! Compare ABI-relevant fields rather than doc comments and argument names.
use std::collections::BTreeMap;
use std::fmt::Write;

use super::Unit;
use crate::codegen::ir::{Item, Type};

pub(super) fn differences(names: &[String], units: &[Unit]) -> Vec<String> {
    let mut rows = BTreeMap::<String, Vec<Option<String>>>::new();
    for (i, (parsed, _)) in units.iter().enumerate() {
        let mut row = |key: String, detail: String| {
            rows.entry(key).or_insert_with(|| vec![None; units.len()])[i] = Some(detail);
        };
        if let Some(width) = parsed.pointer_width {
            row("pointer width".into(), format!("{width} bits"));
        }
        let ty = |t: &Type| {
            let mut text = super::super::rust_type(t);
            match t {
                Type::Long | Type::ULong => {
                    if let Some(bits) = parsed.long_width {
                        let _ = write!(text, " ({bits} bits)");
                    }
                }
                Type::Char => match parsed.char_signed {
                    Some(true) => text.push_str(" (signed)"),
                    Some(false) => text.push_str(" (unsigned)"),
                    None => {}
                },
                _ => {}
            }
            text
        };
        for item in &parsed.header.items {
            match item {
                Item::Record(r) => {
                    let mut desc = format!("{:?}", r.kind);
                    if let Some(body) = &r.body {
                        let _ = write!(desc, " size {} align {}", body.size, body.align);
                        for field in &body.fields {
                            let _ = write!(
                                desc,
                                ", {} {} at bit {}",
                                ty(&field.ty),
                                field.name,
                                field.offset_bits
                            );
                            if let Some(bits) = field.bit_width {
                                let _ = write!(desc, " width {bits}");
                            }
                        }
                    } else if let Some((size, align)) = r.opaque_layout {
                        let _ = write!(desc, " opaque size {size} align {align}");
                    } else {
                        desc.push_str(" incomplete");
                    }
                    row(format!("record {}", r.name), desc);
                }
                Item::Function(f) | Item::VirtualMethod { function: f, .. } => {
                    let symbol = match item {
                        Item::VirtualMethod { slot, .. } => format!("vtable slot {slot}"),
                        _ => f.symbol().to_owned(),
                    };
                    let mut args = f.params.iter().map(|p| ty(&p.ty)).collect::<Vec<_>>();
                    if f.variadic {
                        args.push("...".into());
                    }
                    row(
                        format!("function {}", f.name),
                        format!(
                            "{} {}({}) -> {}",
                            f.abi.as_str(),
                            symbol,
                            args.join(", "),
                            ty(&f.ret)
                        ),
                    );
                }
                Item::Var(v) => row(
                    format!("variable {}", v.name),
                    format!(
                        "{}{} {}",
                        if v.is_const { "const " } else { "" },
                        ty(&v.ty),
                        v.symbol()
                    ),
                ),
                Item::Typedef(t) => row(format!("typedef {}", t.name), ty(&t.ty)),
                Item::Enum(e) => {
                    if let Some(n) = &e.name {
                        row(format!("enum {n}"), ty(&e.repr));
                    }
                    for v in &e.variants {
                        row(format!("enumerator {}", v.name), v.value.to_string());
                    }
                }
                Item::Const(c) => row(format!("constant {}", c.name), format!("{:?}", c.value)),
                Item::MacroFn(m) => row(
                    format!("macro {}", m.name),
                    format!("{} {:?}", m.target, m.args),
                ),
            }
        }
    }
    rows.into_iter()
        .filter_map(|(key, values)| {
            if values.iter().all(|v| *v == values[0]) {
                return None;
            }
            let mut diff = key;
            for (name, value) in names.iter().zip(values) {
                let _ = write!(diff, "\n  {name}: {}", value.as_deref().unwrap_or("absent"));
            }
            Some(diff)
        })
        .collect()
}
