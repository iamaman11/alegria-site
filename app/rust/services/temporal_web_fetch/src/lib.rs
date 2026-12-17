//! Native public HTTPS acquisition boundary shared by the independent
//! Web owner operations.
//!
//! The library performs real HTTP and immutable byte persistence. It cannot
//! mint a Temporal `OwnerResultV1`, register a trusted route, or authorize an
//! operator grant. Those effects require the separate live issuer/PG fencing
//! path, so the library alone is not a public MCP server.

pub mod archive;
pub mod checkpoint;
pub mod crawl;
pub mod page;
