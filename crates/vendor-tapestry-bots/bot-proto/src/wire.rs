//! Helpers for wire representations: closed string enums, bounded text and clamping.
//!
//! Every enum on the wire is a closed set of explicit strings, declared once with
//! [`wire_enum!`](crate::wire_enum). The string is the contract; the Rust variant name may change.

use std::fmt;

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

/// A string that named no variant of a closed wire enum.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown {type_name} value {value:?}")]
pub struct UnknownVariant {
    /// The Rust type that was being parsed.
    pub type_name: &'static str,
    /// The string that was received.
    pub value: String,
}

/// Declares a closed enum whose wire form is an explicit string per variant.
///
/// Generates `ALL`, `as_str`, `Display`, `FromStr`, `Serialize` and `Deserialize`. Unknown
/// strings are an error; types that must tolerate unknown values (event families, capabilities)
/// use an open string newtype instead (see `VERSIONING.md`).
#[macro_export]
macro_rules! wire_enum {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $( $(#[$vmeta:meta])* $variant:ident = $wire:literal ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum $name {
            $( $(#[$vmeta])* $variant ),+
        }

        impl $name {
            /// Every variant, in declaration order.
            pub const ALL: &'static [$name] = &[ $($name::$variant),+ ];

            /// The stable wire string of this variant.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $( $name::$variant => $wire ),+
                }
            }
        }

        impl ::core::fmt::Display for $name {
            fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl ::core::str::FromStr for $name {
            type Err = $crate::wire::UnknownVariant;

            fn from_str(s: &str) -> ::core::result::Result<Self, Self::Err> {
                match s {
                    $( $wire => Ok($name::$variant), )+
                    _ => Err($crate::wire::UnknownVariant {
                        type_name: stringify!($name),
                        value: s.to_owned(),
                    }),
                }
            }
        }

        impl ::serde::Serialize for $name {
            fn serialize<S: ::serde::Serializer>(&self, s: S) -> ::core::result::Result<S::Ok, S::Error> {
                s.serialize_str(self.as_str())
            }
        }

        impl<'de> ::serde::Deserialize<'de> for $name {
            fn deserialize<D: ::serde::Deserializer<'de>>(d: D) -> ::core::result::Result<Self, D::Error> {
                let s = <::std::string::String as ::serde::Deserialize>::deserialize(d)?;
                s.parse().map_err(<D::Error as ::serde::de::Error>::custom)
            }
        }
    };
}

/// Declares a validated string identifier newtype.
///
/// Identifiers are 1 to [`crate::ids::ID_MAX_BYTES`] bytes with no whitespace or control
/// characters. Their content is opaque: nothing may parse meaning out of an id.
#[macro_export]
macro_rules! string_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, ::serde::Serialize, ::serde::Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(::std::string::String);

        impl $name {
            /// Validates and wraps an identifier.
            ///
            /// # Errors
            ///
            /// Returns [`IdError`](crate::ids::IdError) if the string is empty, too long, or
            /// holds whitespace or control characters.
            pub fn new(s: impl Into<::std::string::String>) -> ::core::result::Result<Self, $crate::ids::IdError> {
                let s = s.into();
                $crate::ids::validate_id(&s)?;
                Ok(Self(s))
            }

            /// The identifier as a string slice.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl ::core::convert::TryFrom<::std::string::String> for $name {
            type Error = $crate::ids::IdError;

            fn try_from(s: ::std::string::String) -> ::core::result::Result<Self, Self::Error> {
                Self::new(s)
            }
        }

        impl ::core::convert::From<$name> for ::std::string::String {
            fn from(id: $name) -> Self {
                id.0
            }
        }

        impl ::core::fmt::Display for $name {
            fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl ::core::str::FromStr for $name {
            type Err = $crate::ids::IdError;

            fn from_str(s: &str) -> ::core::result::Result<Self, Self::Err> {
                Self::new(s)
            }
        }
    };
}

/// Text that failed a length bound.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{field} is {len} characters, over the limit of {max}")]
pub struct TooLong {
    /// The field that was too long.
    pub field: &'static str,
    /// Its length in characters.
    pub len: usize,
    /// The limit in characters.
    pub max: usize,
}

/// Cuts `s` to at most `max` characters (Unicode scalar values), never splitting a character.
#[must_use]
pub fn clamp_chars(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((byte, _)) => s[..byte].to_owned(),
        None => s.to_owned(),
    }
}

/// Fails when `s` is longer than `max` characters.
///
/// # Errors
///
/// Returns [`TooLong`] naming `field` when the bound is exceeded.
pub fn check_chars(field: &'static str, s: &str, max: usize) -> Result<(), TooLong> {
    let len = s.chars().count();
    if len > max {
        Err(TooLong { field, len, max })
    } else {
        Ok(())
    }
}

/// A short human-facing text, clamped to a field-specific limit when built with [`Clamped::new`].
///
/// The limit is not stored on the wire; readers re-clamp with the same constant.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
#[serde(transparent)]
pub struct Clamped(String);

impl Clamped {
    /// Builds a clamped text of at most `max` characters.
    #[must_use]
    pub fn new(s: &str, max: usize) -> Self {
        Self(clamp_chars(s, max))
    }

    /// The text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether the stored text fits `max` characters (true for anything built by [`Clamped::new`]).
    #[must_use]
    pub fn fits(&self, max: usize) -> bool {
        self.0.chars().count() <= max
    }
}

impl fmt::Display for Clamped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Serde helper: skip a `bool` field when it is `false`, so absent and `false` share one canonical form.
#[must_use]
pub fn is_false(b: &bool) -> bool {
    !*b
}

/// Reads a body tagged by `kind` that may name a kind this reader does not know.
///
/// `known` tries the closed set of kinds. When it fails, because the kind is new to this
/// reader or because the body of a known kind does not fit it, `unknown` receives the kind and
/// every other field as they arrived, so nothing is lost and nothing is skipped (UI-5).
///
/// # Errors
///
/// The input is not an object with a string `kind`.
pub(crate) fn open_body<'de, D, T>(
    deserializer: D,
    known: impl FnOnce(&Value) -> Result<T, serde_json::Error>,
    unknown: impl FnOnce(String, Map<String, Value>) -> T,
) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    let Some(kind) = value.get("kind").and_then(Value::as_str).map(str::to_owned) else {
        return Err(D::Error::custom("a body needs a string `kind`"));
    };
    match known(&value) {
        Ok(body) => Ok(body),
        Err(_) => {
            let Value::Object(mut raw) = value else {
                return Err(D::Error::custom("a body must be an object"));
            };
            raw.remove("kind");
            Ok(unknown(kind, raw))
        }
    }
}

/// Writes an open body back as it arrived: its fields, then its `kind`.
///
/// # Errors
///
/// The serializer failed.
pub(crate) fn serialize_open<S: Serializer>(
    kind: &str,
    raw: &Map<String, Value>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let mut object = raw.clone();
    object.insert("kind".to_owned(), Value::String(kind.to_owned()));
    object.serialize(serializer)
}

/// Serde helper: skip a count field when it is zero, so an absent field and `0` share one form.
#[must_use]
pub fn is_zero(n: &u32) -> bool {
    *n == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_keeps_whole_characters() {
        assert_eq!(clamp_chars("héllo", 2), "hé");
        assert_eq!(clamp_chars("abc", 10), "abc");
        assert_eq!(clamp_chars("", 0), "");
    }

    #[test]
    fn check_chars_counts_characters_not_bytes() {
        assert!(check_chars("f", "ééé", 3).is_ok());
        assert_eq!(
            check_chars("f", "éééé", 3),
            Err(TooLong {
                field: "f",
                len: 4,
                max: 3
            })
        );
    }
}
