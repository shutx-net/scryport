//! The MCP server of `scryport mcp` (doc/phase4.md §5).
//!
//! `tools` is the pure part: the tool catalogue, the translation of tool arguments into a CLI
//! argument list and the mapping of the CLI's output into a `tools/call` result. `base64` encodes
//! the screenshot a result carries.

pub mod base64;
pub mod tools;
