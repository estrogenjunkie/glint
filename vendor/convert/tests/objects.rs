//! The assembled AVIF routines (vendor/rav1e/prebuilt) are files nobody can read: each must be the
//! one its script made.

use std::path::Path;

use sha2::{Digest, Sha256};

#[test]
fn the_assembled_objects_are_the_recorded_ones() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("vendor/rav1e/prebuilt");
    let list = std::fs::read_to_string(dir.join("SHA256SUMS")).unwrap();
    let mut listed = Vec::new();
    for line in list.lines() {
        let (sum, name) = line.split_once("  ").unwrap();
        let bytes = std::fs::read(dir.join(name)).unwrap();
        let actual: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(actual, sum, "{name}");
        listed.push(name.to_string());
    }
    // and there is none besides
    let there = std::fs::read_dir(dir.join("x86_64-windows")).unwrap().count();
    assert_eq!((listed.len(), there), (39, 39));
}
