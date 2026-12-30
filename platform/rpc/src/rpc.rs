use std::io;
use std::io::BufRead;
use std::io::Write;

use serde_json::Value;
use serde_json::json;

pub const PARSE_ERROR: i64 = -32700;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL_ERROR: i64 = -32603;
pub const RESOURCE_NOT_FOUND: i64 = -32002;

/// Reads one JSONL record into `buf`, splitting only on LF and dropping a trailing CR.
/// U+2028 and U+2029 are valid inside JSON strings, so they never split a record.
pub fn read_line<'a>(
  reader: &mut impl BufRead,
  buf: &'a mut Vec<u8>,
) -> io::Result<Option<&'a [u8]>> {
  buf.clear();
  if reader.read_until(b'\n', buf)? == 0 {
    return Ok(None);
  }
  let line = buf.strip_suffix(b"\n").unwrap_or(buf);
  Ok(Some(line.strip_suffix(b"\r").unwrap_or(line)))
}

/// Parses one record, accepting what JavaScript's `JSON.parse` does: lone UTF-16
/// surrogate escapes and invalid UTF-8 become U+FFFD instead of failing the record.
pub fn parse(line: &[u8]) -> serde_json::Result<Value> {
  serde_json::from_slice(line)
    .or_else(|_| serde_json::from_str(&replace_lone_surrogates(&String::from_utf8_lossy(line))))
}

fn replace_lone_surrogates(json: &str) -> String {
  let mut out = String::with_capacity(json.len());
  let mut rest = json;
  while let Some(at) = rest.find('\\') {
    let (text, escape) = rest.split_at(at);
    out.push_str(text);
    let next = escape.get(6..).and_then(escaped_unit);
    let len = match (escaped_unit(escape), next) {
      (Some(0xD800..=0xDBFF), Some(0xDC00..=0xDFFF)) => 12,
      (Some(0xD800..=0xDFFF), _) => {
        out.push('\u{fffd}');
        rest = escape.get(6..).unwrap_or_default();
        continue;
      }
      _ => escape.chars().take(2).map(char::len_utf8).sum(),
    };
    let (escape, tail) = escape.split_at(len);
    out.push_str(escape);
    rest = tail;
  }
  out.push_str(rest);
  out
}

fn escaped_unit(escape: &str) -> Option<u16> {
  u16::from_str_radix(escape.strip_prefix("\\u")?.get(..4)?, 16).ok()
}

pub fn write(
  out: &mut impl Write,
  msg: &Value,
) -> io::Result<()> {
  serde_json::to_writer(&mut *out, msg)?;
  out.write_all(b"\n")?;
  out.flush()
}

#[must_use]
pub fn response(
  id: &Value,
  result: &Value,
) -> Value {
  json!({"jsonrpc": "2.0", "id": id, "result": result})
}

#[must_use]
pub fn error(
  id: &Value,
  code: i64,
  message: &str,
) -> Value {
  json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

#[must_use]
pub fn request(
  id: u64,
  method: &str,
  params: &Value,
) -> Value {
  json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

#[must_use]
pub fn notification(
  method: &str,
  params: &Value,
) -> Value {
  json!({"jsonrpc": "2.0", "method": method, "params": params})
}

#[cfg(test)]
mod tests {
  use super::*;

  fn lines(input: &str) -> io::Result<Vec<Value>> {
    let mut reader = input.as_bytes();
    let mut buf = Vec::new();
    let mut out = Vec::new();
    while let Some(line) = read_line(&mut reader, &mut buf)? {
      out.push(serde_json::from_slice(line)?);
    }
    Ok(out)
  }

  #[test]
  fn splits_on_lf_and_strips_cr() -> io::Result<()> {
    assert_eq!(
      lines("{\"a\":1}\r\n{\"b\":2}\n{\"c\":3}")?,
      [json!({"a": 1}), json!({"b": 2}), json!({"c": 3})]
    );
    Ok(())
  }

  #[test]
  fn keeps_unicode_separators_inside_strings() -> io::Result<()> {
    assert_eq!(
      lines("{\"t\":\"a\u{2028}b\u{2029}c\"}\n")?,
      [json!({"t": "a\u{2028}b\u{2029}c"})]
    );
    Ok(())
  }

  #[test]
  fn replaces_only_lone_surrogates() -> anyhow::Result<()> {
    for (json, expected) in [
      (r#""a\ud83d""#, "a\u{fffd}"),
      (r#""\ude00b""#, "\u{fffd}b"),
      (r#""\ud83d\ud83d\ude00""#, "\u{fffd}\u{1f600}"),
      (r#""\ud83d\n\\ud83d""#, "\u{fffd}\n\\ud83d"),
    ] {
      assert_eq!(parse(json.as_bytes())?, json!(expected), "{json}");
    }
    assert_eq!(parse(b"\"a\xff\"")?, json!("a\u{fffd}"));
    assert!(parse(br#"{"a":"#).is_err());
    Ok(())
  }

  #[test]
  fn writes_one_line_per_record() -> anyhow::Result<()> {
    let mut out = Vec::new();
    write(&mut out, &json!({"t": "a\nb\u{2028}"}))?;
    assert_eq!(String::from_utf8(out)?, "{\"t\":\"a\\nb\u{2028}\"}\n");
    Ok(())
  }
}
