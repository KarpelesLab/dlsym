//! Compile-time guards for explicit Clang targets.

use std::fmt::Write;

use super::Emitter;

impl Emitter<'_> {
    pub(super) fn target_guard(&mut self, triple: &str, pointer_width: Option<u32>) {
        let cfg = target_properties(triple, pointer_width);
        if cfg.is_empty() {
            self.warn(format!("cannot check target `{triple}` at compile time"));
            return;
        }
        let message =
            format!("dlsym bindings generated for {triple} are incompatible with this target");
        let _ = writeln!(
            self.out,
            "\n#[cfg(not(all({})))]\n::core::compile_error!({message:?});",
            predicate(&cfg)
        );
    }
}

pub(super) type Properties = Vec<(&'static str, String)>;

pub(super) fn predicate(properties: &Properties) -> String {
    properties
        .iter()
        .map(|(key, value)| format!("target_{key} = {value:?}"))
        .collect::<Vec<_>>()
        .join(", ")
}

// Clang canonicalizes Rust triples, including OS versions (e.g.
// arm64-apple-macosx14.0.0) and MSVC toolchain versions. Only emit values
// recognized by Rust's check-cfg, leaving unusual triples to layout checks.
pub(super) fn target_properties(triple: &str, pointer_width: Option<u32>) -> Properties {
    let mut cfg = Vec::new();
    let arch = triple.split('-').next().unwrap_or_default();
    let machine = match arch {
        "x86_64" | "x86_64h" | "amd64" => Some(("x86_64", 64, "little")),
        "i386" | "i486" | "i586" | "i686" => Some(("x86", 32, "little")),
        "aarch64" | "arm64" | "arm64e" => Some(("aarch64", 64, "little")),
        "aarch64_be" => Some(("aarch64", 64, "big")),
        "arm64_32" => Some(("aarch64", 32, "little")),
        "arm64ec" => Some(("arm64ec", 64, "little")),
        a if a.starts_with("arm") || a.starts_with("thumb") => {
            let big = a.starts_with("armeb") || a.starts_with("thumbeb");
            Some(("arm", 32, if big { "big" } else { "little" }))
        }
        a if a.starts_with("riscv64") => Some(("riscv64", 64, "little")),
        a if a.starts_with("riscv32") => Some(("riscv32", 32, "little")),
        "s390x" => Some(("s390x", 64, "big")),
        "powerpc64" => Some(("powerpc64", 64, "big")),
        "powerpc64le" => Some(("powerpc64", 64, "little")),
        "powerpc" => Some(("powerpc", 32, "big")),
        "loongarch64" => Some(("loongarch64", 64, "little")),
        _ => None,
    };
    if let Some((arch, width, endian)) = machine {
        // Some Clang versions accept an ILP32 spelling but still use a
        // 64-bit data model. Guard the ABI that Clang actually parsed.
        let ilp32 = triple.ends_with("x32") || triple.ends_with("ilp32");
        let width = pointer_width.unwrap_or(if ilp32 { 32 } else { width });
        cfg.push(("arch", arch.to_owned()));
        cfg.push(("pointer_width", width.to_string()));
        cfg.push(("endian", endian.to_owned()));
    }
    let has = |prefix: &str| triple.split('-').skip(1).any(|p| p.starts_with(prefix));
    let os = if triple == crate::codegen::parse::FULLRUST {
        Some("fullrust")
    } else if has("android") {
        Some("android")
    } else if has("darwin") || has("macos") {
        Some("macos")
    } else if has("xros") || has("visionos") {
        Some("visionos")
    } else {
        [
            "windows",
            "linux",
            "ios",
            "watchos",
            "tvos",
            "freebsd",
            "netbsd",
            "openbsd",
            "dragonfly",
            "illumos",
            "solaris",
        ]
        .into_iter()
        .find(|o| has(o))
    };
    if let Some(os) = os {
        cfg.push(("os", os.to_owned()));
        if matches!(os, "linux" | "windows")
            && let Some(env) = ["msvc", "musl", "gnu", "uclibc"]
                .into_iter()
                .find(|e| has(e))
        {
            cfg.push(("env", env.to_owned()));
        }
        if matches!(os, "ios" | "watchos" | "tvos" | "visionos") {
            let abi = if has("sim") {
                "sim"
            } else if has("macabi") {
                "macabi"
            } else {
                ""
            };
            cfg.push(("abi", abi.to_owned()));
        } else if matches!(machine, Some(("arm", ..)))
            && let Some(abi) = ["eabihf", "eabi"].into_iter().find(|a| triple.ends_with(a))
        {
            cfg.push(("abi", abi.to_owned()));
        }
    }
    cfg
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target_cfg(triple: &str, width: Option<u32>) -> Vec<String> {
        let properties = target_properties(triple, width);
        if properties.is_empty() {
            Vec::new()
        } else {
            predicate(&properties)
                .split(", ")
                .map(str::to_owned)
                .collect()
        }
    }

    #[test]
    fn normalized_clang_triples() {
        for (triple, expected) in [
            (
                "i686-pc-windows-msvc19.33.0",
                ["x86", "32", "little", "windows", "msvc"],
            ),
            (
                "arm64-apple-macosx11.0.0",
                ["aarch64", "64", "little", "macos", ""],
            ),
            (
                "s390x-unknown-linux-gnu",
                ["s390x", "64", "big", "linux", "gnu"],
            ),
            (
                "x86_64-unknown-linux-gnux32",
                ["x86_64", "32", "little", "linux", "gnu"],
            ),
            (
                "aarch64-unknown-linux-android24",
                ["aarch64", "64", "little", "android", ""],
            ),
        ] {
            let keys = ["arch", "pointer_width", "endian", "os", "env"];
            let expected: Vec<_> = keys
                .into_iter()
                .zip(expected)
                .filter(|(_, value)| !value.is_empty())
                .map(|(key, value)| format!("target_{key} = {value:?}"))
                .collect();
            assert_eq!(target_cfg(triple, None), expected);
        }
        assert!(target_cfg("unknown-unknown-unknown", None).is_empty());
        assert!(
            target_cfg("aarch64-unknown-linux-gnu_ilp32", Some(64))
                .contains(&"target_pointer_width = \"64\"".to_owned())
        );
    }

    #[test]
    fn targets_can_differ_only_by_abi() {
        for (triple, abi) in [
            ("arm64-apple-ios7.0.0-simulator", "sim"),
            ("arm64-apple-ios13.1.0-macabi", "macabi"),
            ("arm64-apple-ios7.0.0", ""),
            ("armv7-unknown-linux-gnueabihf", "eabihf"),
            ("armv7-unknown-linux-gnueabi", "eabi"),
        ] {
            assert!(target_cfg(triple, None).contains(&format!("target_abi = {abi:?}")));
        }
    }
}
