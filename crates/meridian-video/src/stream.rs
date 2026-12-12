//! Media over HTTP(S): a seekable range-request reader, unencrypted HLS
//! playlists and the MPEG-TS segments they carry.

pub mod http;

#[cfg(test)]
pub(crate) mod loopback;
