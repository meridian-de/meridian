//! Media over HTTP(S): a seekable range-request reader, unencrypted HLS
//! playlists and the MPEG-TS segments they carry.

pub mod hls;
pub mod http;
pub mod ts;

#[cfg(test)]
pub(crate) mod loopback;
