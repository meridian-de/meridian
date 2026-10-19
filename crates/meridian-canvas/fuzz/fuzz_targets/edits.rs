//! Any bytes, read as a commit's edits and applied to a tree.

#![no_main]

use libfuzzer_sys::fuzz_target;
use meridian_canvas::{Decoder, Tree};

fuzz_target!(|bytes: &[u8]| {
    let mut tree: Tree = Tree::default();
    let mut effects = Vec::new();
    for edit in Decoder::new(bytes) {
        let Ok(edit) = edit else { break };
        let _ = tree.apply(edit, &mut effects);
    }
});
