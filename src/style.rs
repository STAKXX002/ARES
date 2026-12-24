#![cfg_attr(not(test), allow(dead_code))]
//! Shared terminal styling, symbols, column padding, and wrapping.
//!
//! Safety invariant ([SECURITY.md] Guarantee #7):
//! Untrusted text MUST be sanitized via [`crate::redact::clean_terminal`]
//! before any ANSI SGR color sequences are wrapped around it.
//! [`Style::paint_untrusted`] enforces that order in one place.

use crate::redact::clean_terminal;

/// Semantic color roles mapped to fixed ANSI SGR sequences.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    RedBold,
    Red,
    Yellow,
    Cyan,
    Green,
    Dim,
}

impl Role {
    fn code(self) -> &'static str {
        match self {
            Role::RedBold => "\x1b[1;31m",
            Role::Red => "\x1b[31m",
            Role::Yellow => "\x1b[33m",
            Role::Cyan => "\x1b[36m",
            Role::Green => "\x1b[32m",
            Role::Dim => "\x1b[2m",
        }
    }
}

/// Semantic status symbols with Unicode (UTF-8 TTY) and plain ASCII fallbacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Symbol {
    Conflict,
    FailingCi,
    Unpushed,
    Uncommitted,
    Behind,
    Clean,
    Error,
}

impl Symbol {
    pub fn as_str(self, unicode: bool) -> &'static str {
        if unicode {
            match self {
                Symbol::Conflict => "✖",
                Symbol::FailingCi => "✖",
                Symbol::Unpushed => "↑",
                Symbol::Uncommitted => "●",
                Symbol::Behind => "↓",
                Symbol::Clean => "✓",
                Symbol::Error => "?",
            }
        } else {
            match self {
                Symbol::Conflict => "[!]",
                Symbol::FailingCi => "[CI]",
                Symbol::Unpushed => "^",
                Symbol::Uncommitted => "*",
                Symbol::Behind => "v",
                Symbol::Clean => "ok",
                Symbol::Error => "ERR",
            }
        }
    }

    pub fn role(self) -> Role {
        match self {
            Symbol::Conflict | Symbol::Error => Role::RedBold,
            Symbol::FailingCi => Role::Red,
            Symbol::Unpushed | Symbol::Uncommitted => Role::Yellow,
            Symbol::Behind => Role::Cyan,
            Symbol::Clean => Role::Green,
        }
    }
}

/// Output style derived from TTY state, `NO_COLOR`, `TERM`, and locale.
///
/// Per <https://no-color.org/>, `NO_COLOR` (when set to a non-empty value)
/// disables color only — it does NOT disable Unicode symbols on a UTF-8 TTY.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Style {
    pub color: bool,
    pub unicode: bool,
}

impl Style {
    pub const fn plain() -> Style {
        Style {
            color: false,
            unicode: false,
        }
    }

    pub fn from_flags(
        stdout_is_tty: bool,
        no_color: bool,
        term_is_dumb: bool,
        utf8_locale: bool,
    ) -> Style {
        let interactive = stdout_is_tty && !term_is_dumb;
        Style {
            color: interactive && !no_color,
            unicode: interactive && utf8_locale,
        }
    }

    /// Wrap trusted static text in an ANSI color sequence when `color` is on.
    pub fn paint(self, text: &str, role: Role) -> String {
        if !self.color || text.is_empty() {
            return text.to_string();
        }
        format!("{}{text}\x1b[0m", role.code())
    }

    /// Sanitize untrusted text FIRST, then wrap in an ANSI color sequence.
    ///
    /// Guarantees attacker-controlled control characters or bidi overrides can
    /// never inject terminal escape sequences.
    pub fn paint_untrusted(self, raw: &str, role: Role) -> String {
        let safe = clean_terminal(raw, '?');
        self.paint(&safe, role)
    }

    /// Render a status symbol with its semantic color (plain text when color is off).
    pub fn badge(self, sym: Symbol, label: &str) -> String {
        let glyph = sym.as_str(self.unicode);
        let text = if label.is_empty() {
            glyph.to_string()
        } else {
            format!("{glyph} {label}")
        };
        self.paint(&text, sym.role())
    }

    /// Render a status symbol followed by sanitized text, padded to `width`
    /// characters based on the plain (uncolored) display length.
    pub fn badge_padded(self, sym: Symbol, label: &str, width: usize) -> String {
        let plain = if label.is_empty() {
            sym.as_str(self.unicode).to_string()
        } else {
            format!("{} {label}", sym.as_str(self.unicode))
        };
        let pad = width.saturating_sub(plain.chars().count());
        format!("{}{}", self.paint(&plain, sym.role()), " ".repeat(pad))
    }
}

/// Right-pad `plain` to at least `width` characters.
/// Always pass sanitized, uncolored text so ANSI bytes never skew alignment.
pub fn pad_right(plain: &str, width: usize) -> String {
    let len = plain.chars().count();
    if len >= width {
        plain.to_string()
    } else {
        format!("{plain}{}", " ".repeat(width - len))
    }
}

/// Wrap sanitized text to fit within `max_width` characters per line, breaking
/// on whitespace and splitting single words longer than `max_width`.
pub fn wrap_lines(text: &str, max_width: usize) -> Vec<String> {
    let max_width = max_width.max(1);
    let safe = clean_terminal(text, '?');
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut cur_len = 0usize;

    for word in safe.split_whitespace() {
        let wlen = word.chars().count();
        if current.is_empty() {
            if wlen <= max_width {
                current.push_str(word);
                cur_len = wlen;
            } else {
                let mut chunk = String::new();
                let mut clen = 0usize;
                for ch in word.chars() {
                    if clen == max_width {
                        lines.push(std::mem::take(&mut chunk));
                        clen = 0;
                    }
                    chunk.push(ch);
                    clen += 1;
                }
                if !chunk.is_empty() {
                    current = chunk;
                    cur_len = clen;
                }
            }
        } else if cur_len + 1 + wlen <= max_width {
            current.push(' ');
            current.push_str(word);
            cur_len += 1 + wlen;
        } else {
            lines.push(std::mem::take(&mut current));
            cur_len = 0;
            if wlen <= max_width {
                current.push_str(word);
                cur_len = wlen;
            } else {
                let mut chunk = String::new();
                let mut clen = 0usize;
                for ch in word.chars() {
                    if clen == max_width {
                        lines.push(std::mem::take(&mut chunk));
                        clen = 0;
                    }
                    chunk.push(ch);
                    clen += 1;
                }
                if !chunk.is_empty() {
                    current = chunk;
                    cur_len = clen;
                }
            }
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// Remove ANSI SGR sequences (`\x1b[...m`) for testing column alignment.
#[cfg(test)]
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.as_str().starts_with('[') {
            chars.next();
            for nc in chars.by_ref() {
                if nc == 'm' {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Detect whether a locale string indicates UTF-8 support.
pub fn is_utf8_locale(val: &str) -> bool {
    let low = val.to_ascii_lowercase();
    low.contains("utf-8") || low.contains("utf8")
}

/// Detect whether the process locale appears to support UTF-8.
pub fn env_is_utf8() -> bool {
    for key in ["LC_ALL", "LC_CTYPE", "LANG"] {
        if let Ok(val) = std::env::var(key) {
            if !val.is_empty() {
                return is_utf8_locale(&val);
            }
        }
    }
    false
}
