//! Plain text from the formatted text a transcription service returns.
//!
//! The transcription service formats dictated lists and paragraphs as HTML (`<ol><li>…</li></ol>`,
//! `<p>…</p>`), which an input box would show verbatim.

use std::borrow::Cow;

/// Converts the HTML of a transcript to plain text with markdown lists: `<ol>` items become
/// `1. …` lines, `<ul>` items `- …` lines, `<p>` and `<br>` line breaks, entities are decoded and
/// other tags dropped. Text without tags comes back unchanged.
pub fn to_plain_text(transcript: &str) -> Cow<'_, str> {
    if !contains_tag(transcript) {
        return Cow::Borrowed(transcript);
    }
    let mut writer = Writer::default();
    let mut rest = transcript;
    while !rest.is_empty() {
        match rest.find('<') {
            Some(start) => {
                writer.text(&rest[..start]);
                rest = &rest[start..];
                match parse_tag(rest) {
                    Some((tag, length)) => {
                        writer.tag(tag);
                        rest = &rest[length..];
                    }
                    None => {
                        writer.text("<");
                        rest = &rest[1..];
                    }
                }
            }
            None => {
                writer.text(rest);
                rest = "";
            }
        }
    }
    Cow::Owned(writer.finish())
}

fn contains_tag(text: &str) -> bool {
    text.match_indices('<')
        .any(|(start, _)| parse_tag(&text[start..]).is_some())
}

#[derive(Debug, PartialEq, Eq)]
enum Tag<'a> {
    Open { name: String, attributes: &'a str },
    Close { name: String },
    Comment,
}

/// The tag at the start of `text` and its length in bytes, when `text` starts with one.
fn parse_tag(text: &str) -> Option<(Tag<'_>, usize)> {
    if let Some(comment) = text.strip_prefix("<!--") {
        let end = comment.find("-->")?;
        return Some((Tag::Comment, 4 + end + 3));
    }
    let inner = text.strip_prefix('<')?;
    let (is_close, body) = match inner.strip_prefix('/') {
        Some(body) => (true, body),
        None => (false, inner),
    };
    if !body.starts_with(|character: char| character.is_ascii_alphabetic()) {
        return None;
    }
    let end = body.find('>')?;
    let contents = &body[..end];
    if contents.contains('<') {
        return None;
    }
    let name_length = contents
        .find(|character: char| !character.is_ascii_alphanumeric())
        .unwrap_or(contents.len());
    let name = contents[..name_length].to_ascii_lowercase();
    let length = text.len() - body.len() + end + 1;
    let tag = if is_close {
        Tag::Close { name }
    } else {
        Tag::Open {
            name,
            attributes: contents[name_length..].trim_end_matches('/'),
        }
    };
    Some((tag, length))
}

#[derive(Debug)]
enum List {
    Ordered { next: u32 },
    Unordered,
}

#[derive(Debug, Default)]
struct Writer {
    out: String,
    lists: Vec<List>,
    /// Line breaks owed before the next text: 1 starts a line, 2 leaves a blank line.
    pending_breaks: usize,
    /// The marker of a list item whose text has not started yet.
    pending_marker: Option<String>,
}

impl Writer {
    fn text(&mut self, raw: &str) {
        let decoded = decode_entities(raw);
        let at_line_start =
            self.out.is_empty() || self.pending_breaks > 0 || self.pending_marker.is_some();
        let text = if at_line_start || self.out.ends_with('\n') {
            decoded.trim_start()
        } else {
            decoded.as_ref()
        };
        if text.is_empty() {
            return;
        }
        if !self.out.is_empty() && self.pending_breaks > 0 {
            self.trim_trailing_spaces();
            let existing = self.out.len() - self.out.trim_end_matches('\n').len();
            for _ in existing..self.pending_breaks {
                self.out.push('\n');
            }
        }
        self.pending_breaks = 0;
        if let Some(marker) = self.pending_marker.take() {
            self.out.push_str(&marker);
        }
        self.out.push_str(text);
    }

    fn tag(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Open { name, attributes } => match name.as_str() {
                "br" => {
                    self.trim_trailing_spaces();
                    if self.pending_breaks == 0 && !self.out.is_empty() {
                        self.out.push('\n');
                    }
                }
                "ol" => self.open_list(List::Ordered {
                    next: list_start(attributes),
                }),
                "ul" => self.open_list(List::Unordered),
                "li" => self.open_item(),
                name if is_block(name) => self.block_break(),
                _ => {}
            },
            Tag::Close { name } => match name.as_str() {
                "ol" | "ul" => {
                    self.lists.pop();
                    self.pending_marker = None;
                    self.block_break();
                }
                "li" => self.request_breaks(1),
                name if is_block(name) => self.block_break(),
                _ => {}
            },
            Tag::Comment => {}
        }
    }

    fn open_list(&mut self, list: List) {
        if self.lists.is_empty() {
            self.request_breaks(2);
        } else {
            self.request_breaks(1);
        }
        self.lists.push(list);
    }

    fn open_item(&mut self) {
        self.request_breaks(1);
        let depth = self.lists.len().saturating_sub(1);
        let marker = match self.lists.last_mut() {
            Some(List::Ordered { next }) => {
                let number = *next;
                *next += 1;
                format!("{number}. ")
            }
            Some(List::Unordered) | None => "- ".to_owned(),
        };
        self.pending_marker = Some(format!("{}{marker}", "  ".repeat(depth)));
    }

    /// Paragraphs are separated by a blank line, except inside a list item.
    fn block_break(&mut self) {
        if self.pending_marker.is_some() {
            return;
        }
        let breaks = if self.lists.is_empty() { 2 } else { 1 };
        self.request_breaks(breaks);
    }

    fn request_breaks(&mut self, breaks: usize) {
        self.pending_breaks = self.pending_breaks.max(breaks);
    }

    fn trim_trailing_spaces(&mut self) {
        let trimmed = self.out.trim_end_matches([' ', '\t']).len();
        self.out.truncate(trimmed);
    }

    fn finish(self) -> String {
        self.out.trim().to_owned()
    }
}

fn is_block(name: &str) -> bool {
    matches!(
        name,
        "p" | "div" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "blockquote" | "pre" | "tr"
    )
}

/// The first number of an `<ol>`, from its `start` attribute.
fn list_start(attributes: &str) -> u32 {
    let Some(position) = attributes.to_ascii_lowercase().find("start=") else {
        return 1;
    };
    attributes[position + "start=".len()..]
        .trim_start_matches(['"', '\''])
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .unwrap_or(1)
}

fn decode_entities(text: &str) -> Cow<'_, str> {
    if !text.contains('&') {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let decoded = rest
            .find(';')
            .filter(|&end| end <= 10)
            .and_then(|end| Some((decode_entity(&rest[1..end])?, end)));
        match decoded {
            Some((character, end)) => {
                out.push(character);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// The character an entity name (between `&` and `;`) stands for.
fn decode_entity(name: &str) -> Option<char> {
    if let Some(number) = name.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => number.parse().ok()?,
        };
        return match char::from_u32(code)? {
            '\u{a0}' => Some(' '),
            character => Some(character),
        };
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "lsquo" => '\u{2018}',
        "rsquo" => '\u{2019}',
        "ldquo" => '\u{201c}',
        "rdquo" => '\u{201d}',
        "hellip" => '\u{2026}',
        "ndash" => '\u{2013}',
        "mdash" => '\u{2014}',
        _ => return None,
    })
}

#[cfg(test)]
#[path = "transcript_tests.rs"]
mod tests;
