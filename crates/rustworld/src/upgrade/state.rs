//! The state blob the old process sends: the core's handover blob and the frozen mesh member, as named MessagePack
//! with the two parts as binary strings.

use serde::{Deserialize, Serialize};

/// The state format this build writes.
pub const STATE_FORMAT: u32 = 1;
/// The oldest state format this build reads.
pub const MIN_STATE_FORMAT: u32 = 1;

/// Everything the old process hands over besides descriptors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoverState {
    /// [`STATE_FORMAT`].
    pub format: u32,
    /// The core's blob (`rustworld_core::handover::encode`).
    #[serde(with = "bytes")]
    pub core: Vec<u8>,
    /// The frozen ircu3 member (`FrozenMember::to_bytes`); `None` with the fake mesh backend, which has nothing to
    /// carry.
    #[serde(with = "opt_bytes", default)]
    pub mesh: Option<Vec<u8>>,
}

/// Why a state blob could not be written or read.
#[derive(Debug, thiserror::Error)]
pub enum StateError {
    /// Encoding failed.
    #[error("encoding the state: {0}")]
    Encode(String),
    /// The bytes are not a state blob.
    #[error("decoding the state: {0}")]
    Decode(String),
    /// A format this build does not read.
    #[error("state format {0} (this build reads {MIN_STATE_FORMAT}..={STATE_FORMAT})")]
    Format(u32),
}

impl HandoverState {
    /// The blob.
    pub fn encode(&self) -> Result<Vec<u8>, StateError> {
        rmp_serde::to_vec_named(self).map_err(|e| StateError::Encode(e.to_string()))
    }

    /// Reads a blob written by [`Self::encode`]; the format is checked first.
    pub fn decode(blob: &[u8]) -> Result<HandoverState, StateError> {
        #[derive(Deserialize)]
        struct Header {
            format: u32,
        }
        let header: Header =
            rmp_serde::from_slice(blob).map_err(|e| StateError::Decode(e.to_string()))?;
        if !(MIN_STATE_FORMAT..=STATE_FORMAT).contains(&header.format) {
            return Err(StateError::Format(header.format));
        }
        rmp_serde::from_slice(blob).map_err(|e| StateError::Decode(e.to_string()))
    }
}

/// A byte vector as a MessagePack binary string (an array of integers would be up to twice as large).
mod bytes {
    use serde::de::{Deserializer, Error, SeqAccess, Visitor};
    use serde::ser::Serializer;

    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_bytes(v)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        d.deserialize_byte_buf(BytesVisitor)
    }

    pub struct BytesVisitor;

    impl<'de> Visitor<'de> for BytesVisitor {
        type Value = Vec<u8>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("bytes")
        }

        fn visit_bytes<E: Error>(self, v: &[u8]) -> Result<Vec<u8>, E> {
            Ok(v.to_vec())
        }

        fn visit_byte_buf<E: Error>(self, v: Vec<u8>) -> Result<Vec<u8>, E> {
            Ok(v)
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<u8>, A::Error> {
            let mut out = Vec::new();
            while let Some(b) = seq.next_element::<u8>()? {
                out.push(b);
            }
            Ok(out)
        }
    }
}

/// [`bytes`] for an optional vector.
mod opt_bytes {
    use serde::de::{Deserializer, Error, Visitor};
    use serde::ser::Serializer;

    pub fn serialize<S: Serializer>(v: &Option<Vec<u8>>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Some(v) => s.serialize_some(&Bytes(v)),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<u8>>, D::Error> {
        d.deserialize_option(OptVisitor)
    }

    struct Bytes<'a>(&'a [u8]);

    impl serde::Serialize for Bytes<'_> {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            s.serialize_bytes(self.0)
        }
    }

    struct OptVisitor;

    impl<'de> Visitor<'de> for OptVisitor {
        type Value = Option<Vec<u8>>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("optional bytes")
        }

        fn visit_none<E: Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_unit<E: Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
            super::bytes::deserialize(d).map(Some)
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_state_round_trips_with_binary_parts() {
        let state = HandoverState {
            format: STATE_FORMAT,
            core: vec![1, 2, 3, 250],
            mesh: Some(vec![9; 1000]),
        };
        let blob = state.encode().unwrap();
        // Binary strings: the 1000-byte part costs about 1000 bytes, not up to 2000.
        assert!(blob.len() < 1100, "{}", blob.len());
        assert_eq!(HandoverState::decode(&blob).unwrap(), state);
        let none = HandoverState {
            mesh: None,
            ..state
        };
        assert_eq!(
            HandoverState::decode(&none.encode().unwrap()).unwrap(),
            none
        );
    }

    #[test]
    fn another_format_or_garbage_is_refused() {
        let other = HandoverState {
            format: STATE_FORMAT + 1,
            core: Vec::new(),
            mesh: None,
        };
        assert!(matches!(
            HandoverState::decode(&other.encode().unwrap()),
            Err(StateError::Format(f)) if f == STATE_FORMAT + 1
        ));
        assert!(matches!(
            HandoverState::decode(b"not a blob"),
            Err(StateError::Decode(_))
        ));
    }
}
