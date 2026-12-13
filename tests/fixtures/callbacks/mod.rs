//! Run just this fixture with a fullrust compiler on x86-64 Linux using
//! `CARGO_BUILD_TARGET=x86_64-unknown-linux-fullrust cargo test --target x86_64-unknown-linux-gnu --features codegen --test codegen callbacks`.
//! The generator runs on the host and the nested build inherits the target.

use super::{Builder, Path, compile, compiler, fixtures, parse, run, skip};

#[test]
fn synchronous_callbacks() {
    if cfg!(target_pointer_width = "32") {
        return;
    }
    let Some(cc) = compiler("CC", ["cc", "clang", "gcc"]) else {
        return skip("no C compiler found");
    };
    let fixture = fixtures().with_file_name("callbacks");
    let work = Path::new(env!("CARGO_TARGET_TMPDIR")).join("e2e-callbacks");
    std::fs::create_dir_all(&work).unwrap();
    let lib = work.join(dlsym::library_filename("callbacks"));
    compile(&cc, &fixture.join("callbacks.c"), &lib);
    let mut builder = Builder::new()
        .header(fixture.join("callbacks.h"))
        .struct_name("Callbacks")
        .owned("entry", "entry_free", ["entry_new"])
        .optional("entry_new")
        .optional("notify")
        .optional("missing_*")
        .wrap("apply:callback=first,safe")
        .wrap("apply:callback=second,ret=negative")
        .wrap("notify:callback=fn")
        .wrap("missing_call:callback=fn")
        .wrap("entry_new:callback=init,safe")
        .wrap("entry_map:callback=fn")
        .safe_handle("entry_map")
        .wrap("entry_free:callback=ptr")
        .wrap("missing_name:callback=typo")
        .wrap("missing_duplicate:callback=fn,callback=fn")
        .wrap("missing_variadic:callback=fn");
    if let Ok(target) = std::env::var("CARGO_BUILD_TARGET") {
        builder = builder.target(target);
    }
    let generated = match builder.generate() {
        Ok(g) => g,
        Err(parse::Error::LibClang(e)) => return skip(&e),
        Err(e) => panic!("{e}"),
    };
    let warnings = generated.warnings.join("\n");
    for needle in [
        "callback `ptr` requires a non-variadic C function pointer",
        "callback `fn` requires a non-variadic C function pointer",
        "no parameter `typo`",
        "conflicting annotations for `fn`",
    ] {
        assert!(warnings.contains(needle), "missing {needle} in {warnings}");
    }
    for method in ["apply_rs", "entry_new_owned", "map"] {
        assert!(generated.code.contains(&format!("pub unsafe fn {method}(")));
    }
    run(
        "callbacks",
        &work,
        &generated.code,
        &fixture.join("main.rs"),
        &lib,
    );
}
