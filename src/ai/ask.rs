//! Putting the AI pieces together: send the payload to the local model, check
//! what comes back, and decide what a person gets to read.
//!
//! Three outcomes are possible. The model's statements that pass the checks
//! are shown with their citations. If none pass, or the reply is garbage, the
//! measured facts are shown instead, so `ares ask` is never worse than
//! `ares status`. Problems reaching Ollama at all (not running, model
//! missing, timeout) are errors, reported by the caller.

use super::answer::{self, Checked, Verdict};
use super::ollama::{BackendError, Ollama, Reply};
use super::stream::StatementStream;
use crate::facts::Facts;

/// Shown after every answer.
pub const NOTE: &str =
    "ids, numbers, repo names, and claim words were matched against measured facts; meaning is not verified";

/// How many rejection reasons and fallback facts are listed before cutting off.
const MAX_REASONS: usize = 5;
#[cfg(test)]
const MAX_FALLBACK_FACTS: usize = 60;

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// At least one statement passed. `shown` keeps the model's order and
    /// holds verified statements and uncited general remarks.
    Answered {
        shown: Vec<Checked>,
        rejected: Vec<String>,
    },
    /// The model reported that the measured facts cannot answer the question.
    CannotAnswer,
    /// Nothing usable came back; show the facts instead.
    Unusable {
        reason: String,
        rejected: Vec<String>,
    },
}

/// The result of asking, with what the caller needs to finish the display.
#[derive(Debug, PartialEq, Eq)]
pub struct Asked {
    pub outcome: Outcome,
    /// How many verified statements were already handed to the `on_verified`
    /// callback while the reply was streaming. The caller must not show
    /// those again.
    pub streamed: usize,
    /// The model hit its length limit; its answer is incomplete.
    pub cut_off: bool,
}

/// Send `prompt` to the model and check the reply against `facts`, without
/// any live display. See [`ask_with`]. A convenience for tests.
#[cfg(test)]
pub fn ask(
    prompt: &str,
    facts: &Facts,
    alias: bool,
    show_rejected: bool,
    ollama: &Ollama,
) -> Result<Outcome, BackendError> {
    ask_with(prompt, facts, alias, show_rejected, ollama, &mut |_| {}).map(|a| a.outcome)
}

/// Send `prompt` to the model and check the reply against `facts`.
///
/// The reply is read as it streams in. Each statement is checked the moment
/// it is complete, and `on_verified` is called right away for every one that
/// passes, so it can be shown while the model is still writing. Statements
/// that fail are never passed on.
///
/// `alias` must match what the payload was built with. Errors are only for
/// not being able to get an answer at all; a bad answer is an
/// [`Outcome::Unusable`].
pub fn ask_with(
    prompt: &str,
    facts: &Facts,
    alias: bool,
    show_rejected: bool,
    ollama: &Ollama,
    on_verified: &mut dyn FnMut(&Checked),
) -> Result<Asked, BackendError> {
    let mut stream = StatementStream::new();
    let mut checked: Vec<Checked> = Vec::new();
    let mut streamed = 0usize;
    let result = ollama.complete_stream(prompt, &mut |piece| {
        for object in stream.push(piece) {
            if checked.len() >= answer::MAX_STATEMENTS {
                return;
            }
            let Some(statement) = one_statement(&object) else {
                continue;
            };
            let Some(c) = answer::check(&[statement], facts, alias).pop() else {
                continue;
            };
            if c.verdict == Verdict::Verified {
                streamed += 1;
                on_verified(&c);
            }
            checked.push(c);
        }
    });
    let reply = match result {
        Ok(r) => r,
        // The reply could not be read as a whole. If statements were already
        // checked before it broke off, they stand; otherwise it is unusable.
        Err(e @ BackendError::BadResponse(_)) => {
            if checked.is_empty() {
                return Ok(Asked {
                    outcome: Outcome::Unusable {
                        reason: e.to_string(),
                        rejected: Vec::new(),
                    },
                    streamed: 0,
                    cut_off: false,
                });
            }
            Reply {
                text: String::new(),
                truncated: true,
            }
        }
        Err(e) => return Err(e),
    };

    let outcome = if !checked.is_empty() {
        outcome_from(checked, show_rejected)
    } else if reply.truncated {
        Outcome::Unusable {
            reason: BackendError::Truncated.to_string(),
            rejected: Vec::new(),
        }
    } else {
        // Nothing was found while streaming: the reply may have another
        // shape, or be garbage. Judge it as a whole for the usual reasons.
        judge(&reply.text, facts, alias, show_rejected)
    };
    Ok(Asked {
        outcome,
        streamed,
        cut_off: reply.truncated,
    })
}

/// Parse one statement object found by the stream.
fn one_statement(object: &str) -> Option<answer::Statement> {
    answer::parse(&format!("{{\"statements\":[{object}]}}"))
        .ok()
        .and_then(|v| v.into_iter().next())
}

/// Check a raw model reply. Split out from [`ask_with`] so it needs no server.
///
/// With `show_rejected`, each rejection reason also carries the statement that
/// failed, so a person can see what the model said. Off by default: statements
/// that fail the checks are not shown.
pub fn judge(reply: &str, facts: &Facts, alias: bool, show_rejected: bool) -> Outcome {
    match answer::parse(reply) {
        Ok(statements) => outcome_from(answer::check(&statements, facts, alias), show_rejected),
        Err(reason) => Outcome::Unusable {
            reason,
            rejected: Vec::new(),
        },
    }
}

/// Decide the outcome from statements that have been checked.
fn outcome_from(checked: Vec<Checked>, show_rejected: bool) -> Outcome {
    let total = checked.len();
    let details: Vec<String> = checked
        .iter()
        .filter_map(|c| match &c.verdict {
            Verdict::Rejected(reason) if show_rejected => Some(format!(
                "{reason} (the statement was: {:?}, citing [{}])",
                c.statement.text,
                c.statement.cites.join(", ")
            )),
            Verdict::Rejected(reason) => Some(reason.clone()),
            _ => None,
        })
        .collect();
    let review = answer::review(checked);
    if review.shown.iter().any(|c| c.verdict == Verdict::Verified) {
        return Outcome::Answered {
            shown: review.shown,
            rejected: details,
        };
    }
    if !review.shown.is_empty()
        && details.is_empty()
        && review
            .shown
            .iter()
            .all(|c| c.verdict == Verdict::Inferred && says_cannot_answer(&c.statement.text))
    {
        return Outcome::CannotAnswer;
    }
    let reason = if total == 0 {
        "the model gave no statements"
    } else if review.shown.is_empty() {
        "none of the model's statements passed the checks"
    } else {
        "the model gave no statement backed by a measured fact"
    };
    Outcome::Unusable {
        reason: reason.to_string(),
        rejected: details,
    }
}

fn says_cannot_answer(text: &str) -> bool {
    let low = text.to_ascii_lowercase();
    [
        "do not answer",
        "does not answer",
        "cannot answer",
        "don't answer",
        "can't answer",
        "do not contain the answer",
        "not enough information",
    ]
    .iter()
    .any(|p| low.contains(p))
}

fn show(text: &str, facts: &Facts, alias: bool) -> String {
    if alias {
        answer::de_alias(text, facts)
    } else {
        text.to_string()
    }
}

/// One statement as a line of the answer, or `None` for a rejected one.
pub fn render_statement(c: &Checked, facts: &Facts, alias: bool) -> Option<String> {
    let text = show(&c.statement.text, facts, alias);
    match c.verdict {
        Verdict::Verified => Some(format!("- {text} [{}]\n", c.statement.cites.join(", "))),
        Verdict::Inferred => Some(format!("- {text} (inferred, no fact cited)\n")),
        Verdict::Rejected(_) => None,
    }
}

/// Everything after the statements that were already shown live: the
/// remaining statements (inferred ones, and any verified statement past the
/// first `skip_verified`), the rejections, and the closing note.
pub fn render_tail(
    shown: &[Checked],
    skip_verified: usize,
    rejected: &[String],
    facts: &Facts,
    alias: bool,
    model: &str,
) -> String {
    let mut out = String::new();
    let mut verified_seen = 0usize;
    for c in shown {
        if c.verdict == Verdict::Verified {
            verified_seen += 1;
            if verified_seen <= skip_verified {
                continue;
            }
        }
        if let Some(line) = render_statement(c, facts, alias) {
            out.push_str(&line);
        }
    }
    if !rejected.is_empty() {
        out.push('\n');
        out.push_str(&render_rejections(rejected, facts, alias));
    }
    out.push_str(&format!(
        "\nAnswered by {model} through Ollama on this machine; {NOTE}.\n"
    ));
    out
}

/// The whole answer a person reads, when nothing was shown live. Real names
/// are restored when `alias` was on. A convenience for tests.
#[cfg(test)]
pub fn render_answer(
    shown: &[Checked],
    rejected: &[String],
    facts: &Facts,
    alias: bool,
    model: &str,
) -> String {
    render_tail(shown, 0, rejected, facts, alias, model)
}

/// The count of rejected statements and the reasons, one per line.
pub fn render_rejections(rejected: &[String], facts: &Facts, alias: bool) -> String {
    let n = rejected.len();
    let mut out = format!(
        "{n} {} rejected by the checks:\n",
        if n == 1 {
            "statement was"
        } else {
            "statements were"
        }
    );
    for reason in rejected.iter().take(MAX_REASONS) {
        out.push_str(&format!("  - {}\n", show(reason, facts, alias)));
    }
    if n > MAX_REASONS {
        out.push_str(&format!("  - and {} more\n", n - MAX_REASONS));
    }
    out
}

/// What is shown when the model gave nothing usable: the measured facts
/// themselves, with their ids, using real names (this never leaves the machine).
#[cfg(test)]
pub fn render_facts(facts: &Facts) -> String {
    let mut out = String::from("Measured facts:\n");
    for f in facts.facts.iter().take(MAX_FALLBACK_FACTS) {
        let sentence = match facts.subject_name(f, false) {
            Some(name) => format!("{name} {}", f.predicate),
            None => f.predicate.clone(),
        };
        out.push_str(&format!("  {:<5}{sentence}\n", f.label()));
    }
    let more = facts.facts.len().saturating_sub(MAX_FALLBACK_FACTS) + facts.omitted;
    if more > 0 {
        out.push_str(&format!(
            "  ... and {more} more; `ares status` shows the full picture\n"
        ));
    }
    out
}
