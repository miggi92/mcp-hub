//! Changing one member of a JSON object in a file someone else owns, and
//! nothing else (ADR-0044): every byte outside that member stays as the
//! client wrote it, its key order, spacing and number formatting included.
//!
//! The text is checked with `serde_json` first, so the scanner here only has
//! to find where things are. The caller parses the result again and compares
//! it with the change it meant to make.

use serde_json::Value;

/// Where one member of an object is in the text.
#[derive(Debug, Clone)]
pub(crate) struct Member {
    pub key: String,
    pub key_start: usize,
    pub value_start: usize,
    pub value_end: usize,
}

/// Where an object is in the text, and its members.
#[derive(Debug, Clone)]
pub(crate) struct Object {
    pub open: usize,
    pub close: usize,
    pub members: Vec<Member>,
}

impl Object {
    pub fn member(&self, key: &str) -> Result<Option<&Member>, EditError> {
        let mut found = self.members.iter().filter(|m| m.key == key);
        let first = found.next();
        if found.next().is_some() {
            return Err(EditError::Duplicate(key.to_owned()));
        }
        Ok(first)
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum EditError {
    #[error("the file is not valid JSON at byte {0}")]
    Syntax(usize),
    #[error("{0} is not a JSON object")]
    NotAnObject(String),
    #[error("the key {0:?} appears twice")]
    Duplicate(String),
}

struct Scanner<'a> {
    text: &'a [u8],
    at: usize,
}

impl Scanner<'_> {
    fn skip_space(&mut self) {
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.text.get(self.at) {
            self.at += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.text.get(self.at).copied()
    }

    fn expect(&mut self, byte: u8) -> Result<(), EditError> {
        if self.peek() == Some(byte) {
            self.at += 1;
            Ok(())
        } else {
            Err(EditError::Syntax(self.at))
        }
    }

    /// A string, from its opening quote to after its closing one.
    fn string(&mut self) -> Result<(), EditError> {
        self.expect(b'"')?;
        loop {
            match self.peek() {
                None => return Err(EditError::Syntax(self.at)),
                Some(b'"') => {
                    self.at += 1;
                    return Ok(());
                }
                Some(b'\\') => self.at += 2,
                Some(_) => self.at += 1,
            }
        }
    }

    /// Any value, without looking inside it.
    fn value(&mut self) -> Result<(), EditError> {
        match self.peek() {
            Some(b'"') => self.string(),
            Some(open @ (b'{' | b'[')) => {
                let close = if open == b'{' { b'}' } else { b']' };
                self.at += 1;
                let mut depth = 1usize;
                while depth > 0 {
                    match self.peek() {
                        None => return Err(EditError::Syntax(self.at)),
                        Some(b'"') => {
                            self.string()?;
                            continue;
                        }
                        Some(b) if b == open => depth += 1,
                        Some(b) if b == close => depth -= 1,
                        // A mismatched bracket would have failed serde_json.
                        Some(_) => {}
                    }
                    self.at += 1;
                }
                Ok(())
            }
            Some(_) => {
                // A number or a literal runs to the next delimiter.
                let start = self.at;
                while let Some(b) = self.peek() {
                    if matches!(b, b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r') {
                        break;
                    }
                    self.at += 1;
                }
                if self.at == start {
                    Err(EditError::Syntax(start))
                } else {
                    Ok(())
                }
            }
            None => Err(EditError::Syntax(self.at)),
        }
    }
}

/// The object that starts at `start` (after any space), with its members.
pub(crate) fn object_at(text: &str, start: usize, what: &str) -> Result<Object, EditError> {
    let mut s = Scanner {
        text: text.as_bytes(),
        at: start,
    };
    s.skip_space();
    if s.peek() != Some(b'{') {
        return Err(EditError::NotAnObject(what.to_owned()));
    }
    let open = s.at;
    s.at += 1;
    let mut members = Vec::new();
    s.skip_space();
    if s.peek() == Some(b'}') {
        return Ok(Object {
            open,
            close: s.at,
            members,
        });
    }
    loop {
        s.skip_space();
        let key_start = s.at;
        s.string()?;
        let key: String = serde_json::from_str(&text[key_start..s.at])
            .map_err(|_| EditError::Syntax(key_start))?;
        s.skip_space();
        s.expect(b':')?;
        s.skip_space();
        let value_start = s.at;
        s.value()?;
        members.push(Member {
            key,
            key_start,
            value_start,
            value_end: s.at,
        });
        s.skip_space();
        match s.peek() {
            Some(b',') => s.at += 1,
            Some(b'}') => {
                return Ok(Object {
                    open,
                    close: s.at,
                    members,
                });
            }
            _ => return Err(EditError::Syntax(s.at)),
        }
    }
}

/// The space at the start of the line that `at` is on.
fn indent_of_line(text: &str, at: usize) -> &str {
    let line_start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let line = &text[line_start..];
    let end = line
        .find(|c: char| c != ' ' && c != '\t')
        .unwrap_or(line.len());
    &line[..end]
}

/// How the file breaks lines, so inserted lines match.
pub(crate) fn newline_of(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

/// `value`, pretty-printed with two spaces, its later lines indented by
/// `indent`, so it sits in the file where a member of that indent starts.
pub(crate) fn pretty_at(value: &str, indent: &str, newline: &str) -> String {
    value
        .lines()
        .enumerate()
        .map(|(i, line)| {
            if i == 0 {
                line.to_owned()
            } else {
                format!("{indent}{line}")
            }
        })
        .collect::<Vec<_>>()
        .join(newline)
}

/// The indent one level inside `object`: its members' own, or its line's
/// plus two spaces when it has none.
fn member_indent(text: &str, object: &Object) -> String {
    match object.members.first() {
        Some(first) => indent_of_line(text, first.key_start).to_owned(),
        None => format!("{}  ", indent_of_line(text, object.open)),
    }
}

/// Set `key` in `object` to `value_text` (pretty JSON, two-space indent):
/// replaced in place when it is there, added as the last member when not.
pub(crate) fn set_member(
    text: &str,
    object: &Object,
    key: &str,
    value_text: &str,
) -> Result<String, EditError> {
    let newline = newline_of(text);
    let indent = member_indent(text, object);
    let key_json = Value::String(key.to_owned()).to_string();
    if let Some(member) = object.member(key)? {
        let line_indent = indent_of_line(text, member.key_start);
        let value = pretty_at(value_text, line_indent, newline);
        return Ok(format!(
            "{}{}{}",
            &text[..member.value_start],
            value,
            &text[member.value_end..]
        ));
    }
    let value = pretty_at(value_text, &indent, newline);
    let member = format!("{key_json}: {value}");
    Ok(match object.members.last() {
        Some(last) => format!(
            "{},{newline}{indent}{member}{}",
            &text[..last.value_end],
            &text[last.value_end..]
        ),
        None => {
            let closing = indent_of_line(text, object.open);
            format!(
                "{}{newline}{indent}{member}{newline}{closing}{}",
                &text[..=object.open],
                &text[object.close..]
            )
        }
    })
}

/// Take `key` out of `object`, with the comma that separated it. Nothing
/// changes when it is not there.
pub(crate) fn remove_member(text: &str, object: &Object, key: &str) -> Result<String, EditError> {
    let Some(index) = object.members.iter().position(|m| m.key == key) else {
        return Ok(text.to_owned());
    };
    object.member(key)?;
    let members = &object.members;
    let (start, end) = if members.len() == 1 {
        (object.open + 1, object.close)
    } else if index + 1 < members.len() {
        (members[index].key_start, members[index + 1].key_start)
    } else {
        (members[index - 1].value_end, members[index].value_end)
    };
    Ok(format!("{}{}", &text[..start], &text[end..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(text: &str) -> Object {
        object_at(text, 0, "the file").unwrap()
    }

    #[test]
    fn members_are_found_with_nested_values_and_escapes() {
        let text = r#" { "a" : [1, {"x": "}"}], "b\"q": "v\\", "c": -1.5e3, "d": null } "#;
        let object = root(text);
        let keys: Vec<_> = object.members.iter().map(|m| m.key.as_str()).collect();
        assert_eq!(keys, ["a", "b\"q", "c", "d"]);
        let c = &object.members[2];
        assert_eq!(&text[c.value_start..c.value_end], "-1.5e3");
        assert_eq!(
            object_at("[1]", 0, "the file").unwrap_err(),
            EditError::NotAnObject("the file".into())
        );
    }

    #[test]
    fn setting_keeps_every_other_byte() {
        let text = "{\n    \"z\": 1,\n    \"a\": {\"k\":   2}\n}\n";
        let added = set_member(text, &root(text), "m", "{\n  \"x\": true\n}").unwrap();
        assert_eq!(
            added,
            "{\n    \"z\": 1,\n    \"a\": {\"k\":   2},\n    \"m\": {\n      \"x\": true\n    }\n}\n"
        );
        let replaced = set_member(&added, &root(&added), "z", "[]").unwrap();
        assert!(replaced.starts_with("{\n    \"z\": [],\n    \"a\": {\"k\":   2},"));

        let empty = "{}";
        assert_eq!(
            set_member(empty, &root(empty), "m", "1").unwrap(),
            "{\n  \"m\": 1\n}"
        );
        let crlf = "{\r\n  \"a\": 1\r\n}";
        assert_eq!(
            set_member(crlf, &root(crlf), "b", "{\n  \"c\": 2\n}").unwrap(),
            "{\r\n  \"a\": 1,\r\n  \"b\": {\r\n    \"c\": 2\r\n  }\r\n}"
        );
    }

    #[test]
    fn removing_takes_the_member_and_one_comma() {
        let text = r#"{"a": 1, "b": 2, "c": 3}"#;
        let first = remove_member(text, &root(text), "a").unwrap();
        assert_eq!(first, r#"{"b": 2, "c": 3}"#);
        let middle = remove_member(text, &root(text), "b").unwrap();
        assert_eq!(middle, r#"{"a": 1, "c": 3}"#);
        let last = remove_member(text, &root(text), "c").unwrap();
        assert_eq!(last, r#"{"a": 1, "b": 2}"#);
        let only = r#"{ "a": 1 }"#;
        assert_eq!(remove_member(only, &root(only), "a").unwrap(), "{}");
        assert_eq!(remove_member(text, &root(text), "x").unwrap(), text);
    }

    #[test]
    fn a_key_twice_is_refused() {
        let text = r#"{"a": 1, "a": 2}"#;
        assert_eq!(
            set_member(text, &root(text), "a", "3").unwrap_err(),
            EditError::Duplicate("a".into())
        );
        assert_eq!(
            remove_member(text, &root(text), "a").unwrap_err(),
            EditError::Duplicate("a".into())
        );
    }
}
