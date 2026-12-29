//! The optional AI layer. ARES works fully without it.
//!
//! Principle: ARES observes deterministically and reasons selectively. A
//! model only ever sees [`crate::facts`], never raw repositories, and its
//! output is text for a person to read. Nothing it says is executed.

pub mod answer;
pub mod ask;
pub mod groq;
pub mod http;
pub mod intent;
pub mod ollama;
pub mod payload;
pub mod stream;

#[cfg(test)]
mod tests;
