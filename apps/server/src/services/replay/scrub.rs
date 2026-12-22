//! Data scrubbing of a recording as it is stored, like Relay's
//! `RecordingScrubber`: every string of the rrweb events (text, attribute
//! values, breadcrumbs, network details) goes through
//! [`crate::ingest::pii`], and a value under a key that names a secret
//! (`password`, `X-Auth-Token`...) is filtered whatever it holds.
//!
//! The JSON is re-encoded value by value as it is read. Object keys and
//! numbers are written as they were; only strings change. When nothing was
//! filtered the recording is kept as sent, byte for byte.

use std::borrow::Cow;
use std::cell::Cell;
use std::fmt;
use std::io::Write;

use serde::de::{self, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};

use crate::ingest::pii::{self, FILTERED, Rules};

/// `json`, a recording's events, scrubbed: `None` when nothing in it was
/// filtered, so the caller keeps what was sent. Anything but one JSON array
/// is refused, as an unscrubbed recording is.
pub fn recording(json: &[u8], rules: Rules) -> Result<Option<Vec<u8>>, serde_json::Error> {
    let changed = Cell::new(false);
    let mut out = Vec::with_capacity(json.len());
    let mut de = serde_json::Deserializer::from_slice(json);
    de.deserialize_seq(Value {
        out: &mut out,
        rules,
        secret: false,
        changed: &changed,
    })?;
    de.end()?;
    Ok(changed.get().then_some(out))
}

/// One value to copy: `secret` when a key above it named a secret.
/// `changed` is set once a string is filtered.
struct Value<'a, W> {
    out: &'a mut W,
    rules: Rules,
    secret: bool,
    changed: &'a Cell<bool>,
}

impl<W: Write> Value<'_, W> {
    fn write<E: de::Error>(&mut self, bytes: &[u8]) -> Result<(), E> {
        self.out.write_all(bytes).map_err(E::custom)
    }

    fn json<E: de::Error, T: serde::Serialize + ?Sized>(&mut self, value: &T) -> Result<(), E> {
        serde_json::to_writer(&mut *self.out, value).map_err(E::custom)
    }
}

impl<'de, W: Write> DeserializeSeed<'de> for Value<'_, W> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, de: D) -> Result<(), D::Error> {
        de.deserialize_any(self)
    }
}

impl<'de, W: Write> Visitor<'de> for Value<'_, W> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_bool<E: de::Error>(mut self, v: bool) -> Result<(), E> {
        self.json(&v)
    }

    fn visit_i64<E: de::Error>(mut self, v: i64) -> Result<(), E> {
        self.json(&v)
    }

    fn visit_u64<E: de::Error>(mut self, v: u64) -> Result<(), E> {
        self.json(&v)
    }

    fn visit_f64<E: de::Error>(mut self, v: f64) -> Result<(), E> {
        self.json(&v)
    }

    fn visit_unit<E: de::Error>(mut self) -> Result<(), E> {
        self.write(b"null")
    }

    fn visit_none<E: de::Error>(self) -> Result<(), E> {
        self.visit_unit()
    }

    fn visit_str<E: de::Error>(mut self, v: &str) -> Result<(), E> {
        let scrubbed = if self.secret && !v.is_empty() {
            Some(Cow::Borrowed(FILTERED))
        } else {
            match pii::scrub_text(v, self.rules) {
                Cow::Borrowed(_) => None,
                owned => Some(owned),
            }
        };
        if scrubbed.is_some() {
            self.changed.set(true);
        }
        self.json(scrubbed.as_deref().unwrap_or(v))
    }

    fn visit_borrowed_str<E: de::Error>(self, v: &'de str) -> Result<(), E> {
        self.visit_str(v)
    }

    fn visit_string<E: de::Error>(self, v: String) -> Result<(), E> {
        self.visit_str(&v)
    }

    fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> Result<(), A::Error> {
        self.write(b"[")?;
        let mut first = true;
        loop {
            let element = Element {
                out: &mut *self.out,
                rules: self.rules,
                secret: self.secret,
                changed: self.changed,
                first,
            };
            if seq.next_element_seed(element)?.is_none() {
                break;
            }
            first = false;
        }
        self.write(b"]")
    }

    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<(), A::Error> {
        self.write(b"{")?;
        let mut first = true;
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            if !first {
                self.write(b",")?;
            }
            first = false;
            self.json(key.as_ref())?;
            self.write(b":")?;
            map.next_value_seed(Value {
                out: &mut *self.out,
                rules: self.rules,
                secret: self.secret || pii::is_secret_key(&key),
                changed: self.changed,
            })?;
        }
        self.write(b"}")
    }
}

/// An element of an array: its separator is written only once the element
/// is known to exist, since `next_element_seed` cannot say so beforehand.
struct Element<'a, W> {
    out: &'a mut W,
    rules: Rules,
    secret: bool,
    first: bool,
    changed: &'a Cell<bool>,
}

impl<'de, W: Write> DeserializeSeed<'de> for Element<'_, W> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, de: D) -> Result<(), D::Error> {
        if !self.first {
            self.out.write_all(b",").map_err(de::Error::custom)?;
        }
        Value {
            out: self.out,
            rules: self.rules,
            secret: self.secret,
            changed: self.changed,
        }
        .deserialize(de)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scrub(json: &str, ips: bool) -> String {
        let scrubbed = recording(json.as_bytes(), Rules { ips }).unwrap();
        String::from_utf8(scrubbed.unwrap_or_else(|| json.as_bytes().to_vec())).unwrap()
    }

    #[test]
    fn a_recording_with_nothing_sensitive_is_kept_as_sent() {
        let json = r#"[{"type":2,"data":{"node":{"type":0,"childNodes":[{"type":2,"tagName":"p","attributes":{"class":"x"},"childNodes":[{"type":3,"textContent":"Hello \"world\" é"}]}],"id":1},"initialOffset":{"left":0,"top":-0.5}},"timestamp":1765000000000},{"type":3,"data":{"source":2,"x":1.25e3,"y":null,"flag":true,"list":[]}}]"#;
        assert_eq!(
            recording(json.as_bytes(), Rules { ips: true }).unwrap(),
            None
        );
        // An empty value under a secret key hides nothing either.
        let json = br#"[ {"token": ""} ]"#;
        assert_eq!(recording(json, Rules::default()).unwrap(), None);
    }

    #[test]
    fn the_rest_of_a_scrubbed_recording_is_the_same_json() {
        let json = r#"[{"type":2,"data":{"node":{"type":0,"childNodes":[{"type":2,"tagName":"p","attributes":{"class":"x","data-token":"t"},"childNodes":[{"type":3,"textContent":"Hello \"world\" é"}]}],"id":1},"initialOffset":{"left":0,"top":-0.5}},"timestamp":1765000000000},{"type":3,"data":{"source":2,"x":1.25e3,"y":null,"flag":true,"list":[]}}]"#;
        let mut expected: serde_json::Value = serde_json::from_str(json).unwrap();
        expected[0]["data"]["node"]["childNodes"][0]["attributes"]["data-token"] =
            "[Filtered]".into();
        let scrubbed: serde_json::Value = serde_json::from_str(&scrub(json, true)).unwrap();
        assert_eq!(scrubbed, expected);
    }

    #[test]
    fn text_attributes_and_breadcrumbs_are_scrubbed() {
        let json = r#"[
            {"type":3,"data":{"source":0,"texts":[{"id":5,"value":"Paid with 4111 1111 1111 1111"}]}},
            {"type":2,"data":{"node":{"type":2,"tagName":"input","attributes":{"data-api-key":"sk_live_abc","value":"see https://ada:pw@x.test/"}}}},
            {"type":5,"data":{"tag":"breadcrumb","payload":{"category":"fetch","data":{"request":{"headers":{"Authorization":"Basic YWRhOnB3","X-Count":3}}},"message":"from 203.0.113.9"}}}
        ]"#;
        let scrubbed: serde_json::Value = serde_json::from_str(&scrub(json, true)).unwrap();
        assert_eq!(
            scrubbed[0]["data"]["texts"][0]["value"],
            "Paid with [Filtered]"
        );
        let attributes = &scrubbed[1]["data"]["node"]["attributes"];
        assert_eq!(attributes["data-api-key"], "[Filtered]");
        assert_eq!(attributes["value"], "see https://[Filtered]@x.test/");
        let crumb = &scrubbed[2]["data"]["payload"];
        assert_eq!(
            crumb["data"]["request"]["headers"]["Authorization"],
            "[Filtered]"
        );
        assert_eq!(
            crumb["data"]["request"]["headers"]["X-Count"], 3,
            "numbers are kept"
        );
        assert_eq!(crumb["message"], "from [Filtered]");
        assert_eq!(crumb["category"], "fetch");
    }

    #[test]
    fn everything_under_a_secret_key_is_filtered() {
        let json = r#"[{"credentials":{"user":"ada","list":["a","b"],"n":1},"empty_token":""}]"#;
        assert_eq!(
            scrub(json, false),
            r#"[{"credentials":{"user":"[Filtered]","list":["[Filtered]","[Filtered]"],"n":1},"empty_token":""}]"#
        );
    }

    #[test]
    fn broken_json_is_refused() {
        for broken in [
            r#"[{"a":1},"#,
            r#"{"not":"an array"}"#,
            "[1] [2]",
            r#"["4111 1111 1111 1111"] x"#,
            "",
        ] {
            assert!(
                recording(broken.as_bytes(), Rules::default()).is_err(),
                "{broken}"
            );
        }
    }
}
