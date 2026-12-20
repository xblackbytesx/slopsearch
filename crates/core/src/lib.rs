//! slopsearch core: everything that can be decided without IO, so it is
//! tested without a server, a database or a network.

pub mod ai;
pub mod bangs;
pub mod instant;
pub mod links;
pub mod merge;
pub mod net;
pub mod prefs;
pub mod provider;
pub mod query;
pub mod rules;
pub mod scraped;
pub mod secrets;
pub mod stats;
pub mod text;
