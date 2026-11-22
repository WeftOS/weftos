//! Serde glue for enums whose wire form is a bare slug string.

/// Implements `Serialize`/`Deserialize` through `as_str()` / `from_slug(&str)`.
/// Unknown slugs deserialize into the type's `Unrecognised` variant, so readers fail closed.
macro_rules! impl_slug_serde {
    ($ty:ty) => {
        #[cfg(feature = "serde")]
        impl serde::Serialize for $ty {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        #[cfg(feature = "serde")]
        impl<'de> serde::Deserialize<'de> for $ty {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let raw = <String as serde::Deserialize>::deserialize(deserializer)?;
                Ok(Self::from_slug(&raw))
            }
        }
    };
}
