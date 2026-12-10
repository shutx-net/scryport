//! The committed raylib regression scenario against its committed baselines (doc/phase3.md
//! P3-A8). Ignored by default; needs `SCRYPORT_RAYLIB_FIXTURE` (`nix build .#raylib-odin`).
mod common;
mod p2_support;
mod p3_support;

use common::{Harness, path_str};
use p3_support::{artifacts_dir, run_env};
use std::path::{Path, PathBuf};

#[test]
#[ignore = "needs SCRYPORT_RAYLIB_FIXTURE (nix build .#raylib-odin)"]
fn the_committed_raylib_scenario_passes() {
    let fixture = std::env::var("SCRYPORT_RAYLIB_FIXTURE").unwrap_or_else(|_| {
        panic!("SCRYPORT_RAYLIB_FIXTURE is not set; run `nix build .#raylib-odin` and point it at result/bin/scryport-raylib-odin")
    });
    assert!(
        Path::new(&fixture).is_file(),
        "SCRYPORT_RAYLIB_FIXTURE={fixture} does not exist; run `nix build .#raylib-odin`"
    );
    let dir = Path::new(&fixture).parent().unwrap();
    let path = format!(
        "{}:{}",
        dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let scenario =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/visual/raylib-select.json");
    let h = Harness::new("rv1");
    let art = artifacts_dir("raylib-select");
    let r = run_env(
        &h,
        &[
            "test",
            path_str(&scenario),
            "--timeout",
            "120000",
            "--artifacts",
            path_str(&art.path),
        ],
        &[("PATH", &path)],
        &[],
    );
    assert!(r.ok(), "{}", r.json);
}
