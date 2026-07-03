//! AI providers behind a common interface — **Strategy pattern**.
//! Each provider knows how to: recognize its own requests, its upstream, and build its
//! usage parser. Adding a new provider means one `providers/<x>.rs` file plus one line
//! in the `Catalog`; nothing else changes (open/closed principle).

use crate::usage::UsageParser;

pub trait Provider: Send + Sync {
    /// Short identifier ("anthropic", "openai", …).
    fn id(&self) -> &'static str;

    /// Is this request meant for this provider? (host/path-based routing)
    fn matches(&self, host: &str, path: &str) -> bool;

    /// Upstream API base (e.g. "<https://api.anthropic.com>").
    fn upstream_base(&self) -> &str;

    /// Builds a fresh usage parser for a response — **Factory Method pattern**.
    fn new_parser(&self) -> Box<dyn UsageParser>;

    /// Full upstream URL = base + request path. (provided method, shared by all)
    fn upstream_url(&self, path: &str) -> String {
        format!("{}{}", self.upstream_base().trim_end_matches('/'), path)
    }
}

pub mod anthropic;
pub mod catalog;
pub mod google;
pub mod openai;
