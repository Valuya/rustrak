//! Data scrubbing of a recording as it is stored, like Relay's
//! `RecordingScrubber`: every string of the rrweb events (text, attribute
//! values, breadcrumbs, network details) goes through
//! [`crate::ingest::pii`], and a value under a key that names a secret
//! (`password`, `X-Auth-Token`...) is filtered whatever it holds.
//!
//! The JSON is re-encoded as it is read, one value at a time, so a
//! recording is never whole in memory however large it is: the same promise
//! the unscrubbed path keeps. Object keys and numbers are written as they
//! were; only strings change.

use std::borrow::Cow;
use std::fmt;
use std::io::Write;

use serde::de::{self, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};

use crate::ingest::pii::{self, FILTERED, Rules};

/// Re-encodes the JSON array `de` holds (a recording's events) into
/// `out`, scrubbed. Anything but an array is refused.
pub fn transcode_array<'de, D, W>(de: D, out: &mut W, rules: Rules) -> Result<(), D::Error>
where
    D: Deserializer<'de>,
    W: Write,
{
    de.deserialize_seq(Value {
        out,
        rules,
        secret: false,
    })
}

/// One value to copy: `secret` when a key above it named a secret.
struct Value<'a, W> {
    out: &'a mut W,
    rules: Rules,
    secret: bool,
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
            Cow::Borrowed(FILTERED)
        } else {
            pii::scrub_text(v, self.rules)
        };
        self.json(scrubbed.as_ref())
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
        }
        .deserialize(de)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scrub(json: &str, ips: bool) -> String {
        let mut out = Vec::new();
        let mut de = serde_json::Deserializer::from_str(json);
        transcode_array(&mut de, &mut out, Rules { ips }).unwrap();
        de.end().unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn a_recording_with_nothing_sensitive_is_the_same_json() {
        let json = r#"[{"type":2,"data":{"node":{"type":0,"childNodes":[{"type":2,"tagName":"p","attributes":{"class":"x"},"childNodes":[{"type":3,"textContent":"Hello \"world\" é"}]}],"id":1},"initialOffset":{"left":0,"top":-0.5}},"timestamp":1765000000000},{"type":3,"data":{"source":2,"x":1.25e3,"y":null,"flag":true,"list":[]}}]"#;
        let scrubbed = scrub(json, true);
        let a: serde_json::Value = serde_json::from_str(json).unwrap();
        let b: serde_json::Value = serde_json::from_str(&scrubbed).unwrap();
        assert_eq!(a, b);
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
        let mut out = Vec::new();
        let mut de = serde_json::Deserializer::from_str(r#"[{"a":1},"#);
        assert!(transcode_array(&mut de, &mut out, Rules::default()).is_err());
        let mut de = serde_json::Deserializer::from_str(r#"{"not":"an array"}"#);
        assert!(transcode_array(&mut de, &mut out, Rules::default()).is_err());
    }
}
