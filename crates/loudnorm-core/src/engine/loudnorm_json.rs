//! Parsing the JSON block `loudnorm` prints to stderr with
//! `print_format=json`.
//!
//! The block is the last JSON object in stderr. Every value is a JSON
//! string, and the numbers can be `-inf`, `inf` or `nan`:
//!
//! ```text
//! [Parsed_loudnorm_0 @ 0x...]
//! {
//!     "input_i" : "-25.13",
//!     ...
//!     "normalization_type" : "dynamic",
//!     "target_offset" : "0.01"
//! }
//! ```

use std::collections::HashMap;

use super::{Measurement, NormalizationType};

/// Why the block could not be read.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum JsonError {
    /// No JSON object with `input_i` in the text.
    NotFound,
    /// A required field is missing or not a number.
    BadField(&'static str),
}

/// Finds the **last** JSON object in `stderr` that looks like `loudnorm`
/// output and parses it.
pub(crate) fn parse_last(stderr: &str) -> Result<Measurement, JsonError> {
    let fields = last_object(stderr).ok_or(JsonError::NotFound)?;
    let num = |key: &'static str| -> Result<f64, JsonError> {
        fields
            .get(key)
            .and_then(|v| parse_number(v))
            .ok_or(JsonError::BadField(key))
    };
    let opt = |key: &str| fields.get(key).and_then(|v| parse_number(v));
    Ok(Measurement {
        input_i: num("input_i")?,
        input_tp: num("input_tp")?,
        input_lra: num("input_lra")?,
        input_thresh: num("input_thresh")?,
        target_offset: num("target_offset")?,
        output_i: opt("output_i"),
        output_tp: opt("output_tp"),
        normalization_type: fields
            .get("normalization_type")
            .and_then(|v| match v.trim() {
                "linear" => Some(NormalizationType::Linear),
                "dynamic" => Some(NormalizationType::Dynamic),
                _ => None,
            }),
        decode_errors: 0,
        decode_errors_tail_only: false,
        decoded_secs: None,
    })
}

/// Scans backwards over every `{` and returns the first (that is, last in
/// the text) flat JSON object of strings that contains `input_i`. Other
/// braces, for example in a file name, are skipped.
fn last_object(text: &str) -> Option<HashMap<String, String>> {
    let mut end = text.len();
    while let Some(open) = text[..end].rfind('{') {
        if let Some(close) = text[open..].find('}') {
            let candidate = &text[open..=open + close];
            if let Ok(map) = serde_json::from_str::<HashMap<String, serde_json::Value>>(candidate)
                && map.contains_key("input_i")
            {
                return Some(
                    map.into_iter()
                        .map(|(k, v)| match v {
                            serde_json::Value::String(s) => (k, s),
                            other => (k, other.to_string()),
                        })
                        .collect(),
                );
            }
        }
        end = open;
    }
    None
}

/// Parses a `loudnorm` number: a decimal, or `inf` / `-inf` / `nan`.
/// Rust's `f64` parser is locale-independent and accepts all of these.
fn parse_number(s: &str) -> Option<f64> {
    s.trim().parse::<f64>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASS1: &str = r#"Input #0, wav, from 'weird {name} "x".wav':
  Duration: 00:00:03.00, bitrate: 1536 kb/s
[Parsed_loudnorm_0 @ 0x7fe62ffee040]
{
	"input_i" : "-25.13",
	"input_tp" : "-15.14",
	"input_lra" : "0.00",
	"input_thresh" : "-35.13",
	"output_i" : "-14.01",
	"output_tp" : "-4.01",
	"output_lra" : "0.00",
	"output_thresh" : "-24.01",
	"normalization_type" : "dynamic",
	"target_offset" : "0.01"
}
[out#0/null @ 0x7fe62fff1480] video:0KiB audio:2250KiB
size=N/A time=00:00:03.00 bitrate=N/A speed=44.6x
"#;

    #[test]
    fn parses_a_measure_pass() {
        let m = parse_last(PASS1).unwrap();
        assert_eq!(m.input_i, -25.13);
        assert_eq!(m.input_tp, -15.14);
        assert_eq!(m.input_lra, 0.0);
        assert_eq!(m.input_thresh, -35.13);
        assert_eq!(m.target_offset, 0.01);
        assert_eq!(m.output_i, Some(-14.01));
        assert_eq!(m.output_tp, Some(-4.01));
        assert_eq!(m.normalization_type, Some(NormalizationType::Dynamic));
    }

    #[test]
    fn takes_the_last_object() {
        let text = format!("{}\n{}", PASS1.replace("-25.13", "-1.0"), PASS1);
        assert_eq!(parse_last(&text).unwrap().input_i, -25.13);
    }

    #[test]
    fn handles_infinities() {
        let text = r#"{ "input_i" : "-inf", "input_tp" : "-inf", "input_lra" : "0.00",
            "input_thresh" : "-70.00", "output_i" : "-inf", "output_tp" : "-inf",
            "normalization_type" : "linear", "target_offset" : "inf" }"#;
        let m = parse_last(text).unwrap();
        assert_eq!(m.input_i, f64::NEG_INFINITY);
        assert_eq!(m.target_offset, f64::INFINITY);
        assert_eq!(m.normalization_type, Some(NormalizationType::Linear));
    }

    #[test]
    fn missing_block_or_field() {
        assert_eq!(parse_last("no json here {x}"), Err(JsonError::NotFound));
        assert_eq!(
            parse_last(r#"{"input_i": "-1", "input_tp": "x"}"#),
            Err(JsonError::BadField("input_tp"))
        );
    }
}
