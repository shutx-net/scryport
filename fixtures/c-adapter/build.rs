//! Compiles the C sources of the fixture and links them into the three `#![no_main]` binaries.
//!
//! The C compiler is `$CC` (default `cc`). Outside Cargo the fixture is built with
//! `cc -std=c11 -Wall -Wextra -Wpedantic -Werror -O1 -g -Iadapters/c fixtures/c-adapter/app.c
//! adapters/c/scryport.c -lX11`.
use std::path::{Path, PathBuf};
use std::process::Command;

const FLAGS: [&str; 7] = [
    "-std=c11",
    "-Wall",
    "-Wextra",
    "-Wpedantic",
    "-Werror",
    "-O1",
    "-g",
];

/// Compile `source` (relative to this package) into `<out>/<object>` with `extra` flags.
fn compile(out: &Path, source: &str, object: &str, extra: &[&str]) -> PathBuf {
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let target = out.join(object);
    let status = Command::new(&cc)
        .args(FLAGS)
        .args(extra)
        .arg("-I../../adapters/c")
        .args(["-c", source, "-o"])
        .arg(&target)
        .status()
        .unwrap_or_else(|e| panic!("cannot run the C compiler {cc:?}: {e}"));
    assert!(
        status.success(),
        "{cc} failed for {source} with {status} (extra flags: {extra:?})"
    );
    println!("cargo:rerun-if-changed={source}");
    target
}

/// Pass each of `args` to the linker of the binary `bin`, in order.
fn link(bin: &str, args: &[String]) {
    for arg in args {
        println!("cargo:rustc-link-arg-bin={bin}={arg}");
    }
}

fn path(p: &Path) -> String {
    p.display().to_string()
}

fn main() {
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let adapter = compile(&out, "../../adapters/c/scryport.c", "scryport.o", &[]);
    let adapter_off = compile(
        &out,
        "../../adapters/c/scryport.c",
        "scryport_off.o",
        &["-DSCRYPORT_ADAPTER=0"],
    );
    let app = compile(&out, "app.c", "app.o", &[]);
    let unit_tests = compile(
        &out,
        "../../adapters/c/scryport_test.c",
        "scryport_test.o",
        &[],
    );

    // The objects come first, then the library that satisfies them.
    link(
        "scryport-c-fixture",
        &[path(&app), path(&adapter), "-lX11".into()],
    );
    link(
        "scryport-c-fixture-noadapter",
        &[path(&app), path(&adapter_off), "-lX11".into()],
    );
    link(
        "scryport-c-adapter-test",
        &[path(&unit_tests), path(&adapter)],
    );

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../adapters/c/scryport.h");
    println!("cargo:rerun-if-env-changed=CC");
}
