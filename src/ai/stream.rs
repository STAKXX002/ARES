//! Pull finished statements out of a model's reply while it is still being
//! written, so each one can be checked and shown as soon as it is complete.
//!
//! The reply is JSON shaped like `{"statements":[{...},{...}]}`. This follows
//! just enough of the JSON structure (braces, brackets, strings and escapes)
//! to know when an object inside the `statements` array has closed, and hands
//! back that object's text. It does not judge anything: each object is parsed
//! and checked afterwards by the same code that checks a whole reply.
//!
//! Anything that does not fit the shape (prose around the JSON, code fences,
//! other keys) is skipped, never an error. A reply with a different shape
//! simply yields nothing here, and is handled as a whole at the end.

/// Longest statement object kept, as a guard against a runaway reply.
const MAX_OBJECT_BYTES: usize = 8 * 1024;
const MAX_KEY_BYTES: usize = 64;

#[derive(Default)]
pub struct StatementStream {
    depth: usize,
    in_string: bool,
    escaped: bool,
    /// The key most recently seen directly inside the top-level object.
    last_key: String,
    key_buf: String,
    key_overflow: bool,
    /// Inside the `statements` array.
    in_array: bool,
    /// Inside a statement object, whose text is collected in `current`.
    capturing: bool,
    current: String,
}

impl StatementStream {
    pub fn new() -> StatementStream {
        StatementStream::default()
    }

    #[cfg(test)]
    pub(crate) fn key_buf_len(&self) -> usize {
        self.key_buf.len()
    }

    /// Feed the next piece of the reply. Returns the text of every statement
    /// object that this piece completed, in order.
    pub fn push(&mut self, piece: &str) -> Vec<String> {
        let mut done = Vec::new();
        for ch in piece.chars() {
            if self.in_string {
                if self.capturing {
                    self.current.push(ch);
                } else if self.depth == 1 && !self.key_overflow {
                    if self.key_buf.len() + ch.len_utf8() <= MAX_KEY_BYTES {
                        self.key_buf.push(ch);
                    } else {
                        self.key_overflow = true;
                        self.key_buf.clear();
                    }
                }
                if self.escaped {
                    self.escaped = false;
                } else if ch == '\\' {
                    self.escaped = true;
                } else if ch == '"' {
                    self.in_string = false;
                    if !self.capturing && self.depth == 1 {
                        if self.key_overflow {
                            self.key_buf.clear();
                            self.last_key.clear();
                        } else {
                            self.key_buf.pop(); // the closing quote
                            self.last_key = std::mem::take(&mut self.key_buf);
                        }
                        self.key_overflow = false;
                    }
                }
                self.guard();
                continue;
            }
            match ch {
                '"' => {
                    self.in_string = true;
                    self.key_buf.clear();
                    self.key_overflow = false;
                    if self.capturing {
                        self.current.push(ch);
                    }
                }
                '{' => {
                    self.depth += 1;
                    if self.in_array && self.depth == 3 {
                        self.capturing = true;
                        self.current.clear();
                    }
                    if self.capturing {
                        self.current.push(ch);
                    }
                }
                '[' => {
                    self.depth += 1;
                    if self.depth == 2 {
                        self.in_array = self.last_key == "statements";
                    }
                    if self.capturing {
                        self.current.push(ch);
                    }
                }
                '}' | ']' => {
                    if self.capturing {
                        self.current.push(ch);
                        if ch == '}' && self.depth == 3 {
                            self.capturing = false;
                            done.push(std::mem::take(&mut self.current));
                        }
                    }
                    self.depth = self.depth.saturating_sub(1);
                    if self.depth < 2 {
                        self.in_array = false;
                    }
                }
                _ => {
                    if self.capturing {
                        self.current.push(ch);
                    }
                }
            }
            self.guard();
        }
        done
    }

    /// Stop collecting an object that has grown beyond reason.
    fn guard(&mut self) {
        if self.capturing && self.current.len() > MAX_OBJECT_BYTES {
            self.capturing = false;
            self.current.clear();
            self.in_array = false;
        }
    }
}
