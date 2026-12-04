//! GitHub access through the user's existing `gh` login.
//!
//! ARES never handles a token itself. It asks `gh` to make a small, fixed
//! set of read-only API requests (see [`runner::Query`]).

pub mod activity;
pub mod fetch;
pub mod notifications;
pub mod runner;

#[cfg(test)]
mod tests;
