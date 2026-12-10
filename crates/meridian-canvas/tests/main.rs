mod edits;
#[expect(
    clippy::allow_attributes,
    reason = "float_cmp in tests differs across clippy versions"
)]
#[allow(
    clippy::float_cmp,
    reason = "an animation at rest is exactly at its target"
)]
mod motion;
