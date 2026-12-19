//! Private HTTP/2 streams over inherited stdio. This layer owns neither
//! child processes nor protocol state.
pub mod client;
pub mod server;
