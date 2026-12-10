use derive_new::new;
use serde::{Deserialize, Serialize};
use std::fmt;

// Scalar Wrapper Types – newtype wrappers around primitive Rust types
//  (e.g., `MapString`, `MapBoolean`, `MapInteger`, `MapEnumValue`, `MapBytes`)
//  that support serialization, hashing, and consistent formatting.

// ===============================
// 📦 MapString
// ===============================
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MapString(pub String);

impl fmt::Display for MapString {
    /// Displays the inner `String` directly.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl MapString {
    pub fn into_base_value(self) -> BaseValue {
        BaseValue::StringValue(self)
    }
}

// ===============================
// 📦 MapBoolean
// ===============================
#[derive(Debug, Clone, Serialize, Deserialize, Eq, PartialEq, Hash)]
pub struct MapBoolean(pub bool);

impl fmt::Display for MapBoolean {
    /// Displays the boolean as `true` or `false`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

// ===============================
// 📦 MapInteger
// ===============================
#[derive(Debug, Clone, Serialize, Deserialize, Eq, PartialEq, Hash)]
pub struct MapInteger(pub i64);

impl fmt::Display for MapInteger {
    /// Displays the integer in its standard numeric form.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

// ===============================
// 📦 MapEnumValue
// ===============================
#[derive(Debug, Clone, Serialize, Deserialize, Eq, PartialEq, Hash)]
pub struct MapEnumValue(pub MapString);

impl fmt::Display for MapEnumValue {
    /// Displays the enum value as its inner string representation.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

// ===============================
// 📦 MapBytes
// ===============================
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct MapBytes(pub Vec<u8>);

impl fmt::Display for MapBytes {
    /// Displays the byte vector as a hexadecimal string.
    ///
    /// Example: `MapBytes([1, 2, 3])` → `0x010203`
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "0x{}", hex::encode(&self.0))
    }
}

/// An ordered, homogeneous array of scalar values. Empty vectors can be decoded,
/// but are invalid property assignments; omit the property when it has no values.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum ValueArray {
    String(#[serde(deserialize_with = "deserialize_array_elements")] Vec<MapString>),
    Boolean(#[serde(deserialize_with = "deserialize_array_elements")] Vec<MapBoolean>),
    Integer(#[serde(deserialize_with = "deserialize_array_elements")] Vec<MapInteger>),
    Enum(#[serde(deserialize_with = "deserialize_array_elements")] Vec<MapEnumValue>),
    Bytes(#[serde(deserialize_with = "deserialize_array_elements")] Vec<MapBytes>),
}

/// Native collection ceiling shared by array decoders and PVL v1.
/// Changing this bound changes protocol acceptance and requires deliberate versioning.
pub const MAX_VALUE_ARRAY_ITEMS: usize = 1_024;

/// Reads incrementally without trusting a peer-supplied collection allocation hint.
fn deserialize_array_elements<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Elements<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Elements<T> {
        type Value = Vec<T>;
        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a bounded array of scalar elements")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut sequence: A,
        ) -> Result<Self::Value, A::Error> {
            if sequence.size_hint().is_some_and(|count| count > MAX_VALUE_ARRAY_ITEMS) {
                return Err(serde::de::Error::custom("array exceeds native collection limit"));
            }
            let mut values = Vec::new();
            while let Some(value) = sequence.next_element()? {
                if values.len() == MAX_VALUE_ARRAY_ITEMS {
                    return Err(serde::de::Error::custom("array exceeds native collection limit"));
                }
                values.push(value);
            }
            Ok(values)
        }
    }
    deserializer.deserialize_seq(Elements(std::marker::PhantomData))
}

impl ValueArray {
    /// Returns the scalar representation shared by every element.
    pub fn element_kind(&self) -> BaseValueKind {
        match self {
            Self::String(_) => BaseValueKind::String,
            Self::Boolean(_) => BaseValueKind::Boolean,
            Self::Integer(_) => BaseValueKind::Integer,
            Self::Enum(_) => BaseValueKind::Enum,
            Self::Bytes(_) => BaseValueKind::Bytes,
        }
    }

    /// Returns the number of scalar elements, including duplicates.
    pub fn len(&self) -> usize {
        match self {
            Self::String(v) => v.len(),
            Self::Boolean(v) => v.len(),
            Self::Integer(v) => v.len(),
            Self::Enum(v) => v.len(),
            Self::Bytes(v) => v.len(),
        }
    }

    /// Identifies an invalid empty property assignment.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Projects one scalar for reuse by existing scalar validation operations.
    pub fn element(&self, index: usize) -> Option<BaseValue> {
        match self {
            Self::String(v) => v.get(index).cloned().map(BaseValue::StringValue),
            Self::Boolean(v) => v.get(index).cloned().map(BaseValue::BooleanValue),
            Self::Integer(v) => v.get(index).cloned().map(BaseValue::IntegerValue),
            Self::Enum(v) => v.get(index).cloned().map(BaseValue::EnumValue),
            Self::Bytes(v) => v.get(index).cloned().map(BaseValue::BytesValue),
        }
    }

    /// Tests typed scalar equality without sorting or changing the array.
    pub fn has_duplicates(&self) -> bool {
        fn repeated<T: Eq + std::hash::Hash>(values: &[T]) -> bool {
            let mut seen = std::collections::HashSet::with_capacity(values.len());
            values.iter().any(|value| !seen.insert(value))
        }
        match self {
            Self::String(v) => repeated(v),
            Self::Boolean(v) => repeated(v),
            Self::Integer(v) => repeated(v),
            Self::Enum(v) => repeated(v),
            Self::Bytes(v) => repeated(v),
        }
    }
}

impl ToBaseValue for ValueArray {
    fn to_base_value(self) -> BaseValue {
        BaseValue::ArrayValue(self)
    }
}

// ===============================
// 📦 BaseValue Enum
// ===============================
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, new)]
pub enum BaseValue {
    StringValue(MapString),
    BooleanValue(MapBoolean),
    IntegerValue(MapInteger),
    EnumValue(MapEnumValue), // for simple enum variants
    BytesValue(MapBytes),
    ArrayValue(ValueArray),
}

/// Payload-free discriminant for every runtime [`BaseValue`] representation.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BaseValueKind {
    String,
    Boolean,
    Integer,
    Enum,
    Bytes,
    Array,
}

impl fmt::Display for BaseValueKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::String => write!(f, "String"),
            Self::Boolean => write!(f, "Boolean"),
            Self::Integer => write!(f, "Integer"),
            Self::Enum => write!(f, "Enum"),
            Self::Bytes => write!(f, "Bytes"),
            Self::Array => write!(f, "Array"),
        }
    }
}

impl fmt::Display for BaseValue {
    /// Displays the `BaseValue` in a variant-specific format.
    ///
    /// Examples:
    /// - `StringValue("Hello")`
    /// - `BooleanValue(true)`
    /// - `IntegerValue(42)`
    /// - `EnumValue(Status)`
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BaseValue::StringValue(val) => write!(f, "StringValue(\"{}\")", val),
            BaseValue::BooleanValue(val) => write!(f, "BooleanValue({})", val),
            BaseValue::IntegerValue(val) => write!(f, "IntegerValue({})", val),
            BaseValue::EnumValue(val) => write!(f, "EnumValue({})", val),
            BaseValue::BytesValue(val) => write!(f, "BytesValue({})", val),
            BaseValue::ArrayValue(val) => write!(f, "ArrayValue({val:?})"),
        }
    }
}

impl BaseValue {
    /// Returns the payload-free representation kind of this value.
    pub fn kind(&self) -> BaseValueKind {
        match self {
            Self::StringValue(_) => BaseValueKind::String,
            Self::BooleanValue(_) => BaseValueKind::Boolean,
            Self::IntegerValue(_) => BaseValueKind::Integer,
            Self::EnumValue(_) => BaseValueKind::Enum,
            Self::BytesValue(_) => BaseValueKind::Bytes,
            Self::ArrayValue(_) => BaseValueKind::Array,
        }
    }

    /// Convert any `BaseValue` to raw bytes (big-endian for integers).
    pub fn into_bytes(&self) -> MapBytes {
        match self {
            Self::StringValue(map_string) => MapBytes(map_string.0.clone().into_bytes()),
            Self::BooleanValue(map_bool) => MapBytes(vec![map_bool.0 as u8]),
            Self::IntegerValue(map_int) => MapBytes(map_int.0.to_be_bytes().to_vec()),
            Self::EnumValue(map_enum) => MapBytes(map_enum.0 .0.clone().into_bytes()),
            Self::BytesValue(map_bytes) => map_bytes.clone(),
            Self::ArrayValue(array) => {
                // Preserve scalar kind and element boundaries in compound byte conversion.
                let mut bytes = vec![match array.element_kind() {
                    BaseValueKind::String => 1,
                    BaseValueKind::Boolean => 2,
                    BaseValueKind::Integer => 3,
                    BaseValueKind::Enum => 4,
                    BaseValueKind::Bytes => 5,
                    BaseValueKind::Array => unreachable!(),
                }];
                bytes.extend_from_slice(&(array.len() as u64).to_be_bytes());
                for i in 0..array.len() {
                    let element = array.element(i).expect("index is within array").into_bytes();
                    bytes.extend_from_slice(&(element.0.len() as u64).to_be_bytes());
                    bytes.extend_from_slice(&element.0);
                }
                MapBytes(bytes)
            }
        }
    }
}

#[cfg(test)]
mod base_value_kind_tests {
    use super::*;

    #[test]
    fn kind_and_display_cover_every_base_value_representation() {
        let cases = [
            (BaseValue::StringValue(MapString("value".into())), BaseValueKind::String, "String"),
            (BaseValue::BooleanValue(MapBoolean(true)), BaseValueKind::Boolean, "Boolean"),
            (BaseValue::IntegerValue(MapInteger(42)), BaseValueKind::Integer, "Integer"),
            (
                BaseValue::EnumValue(MapEnumValue(MapString("Member".into()))),
                BaseValueKind::Enum,
                "Enum",
            ),
            (BaseValue::BytesValue(MapBytes(vec![1, 2, 3])), BaseValueKind::Bytes, "Bytes"),
            (
                BaseValue::ArrayValue(ValueArray::String(vec!["item".into()])),
                BaseValueKind::Array,
                "Array",
            ),
        ];

        for (value, expected_kind, expected_display) in cases {
            assert_eq!(value.kind(), expected_kind);
            assert_eq!(expected_kind.to_string(), expected_display);
        }
    }
}

/// Convert a `&BaseValue` to a `String` for display-like usage.
/// (This is intentionally *not* a full lossless conversion for all variants.)
impl Into<String> for &BaseValue {
    fn into(self) -> String {
        match self {
            BaseValue::StringValue(val) => val.0.clone(),
            BaseValue::IntegerValue(val) => val.0.to_string(),
            BaseValue::BooleanValue(val) => val.0.to_string(),
            BaseValue::EnumValue(val) => val.0 .0.clone(),
            BaseValue::BytesValue(val) => val.to_string(),
            BaseValue::ArrayValue(_) => self.to_string(),
        }
    }
}

// ===============================
// 🔀 Canonical conversion API
// ===============================

/// Preferred, explicit conversion into `BaseValue`.
///
/// Import the trait (usually via the prelude) and call:
/// - `"hello".to_base_value()`
/// - `MapString("x".into()).to_base_value()`
/// - `42_i64.to_base_value()`
/// - `true.to_base_value()`
/// - `some_base_value.to_base_value()` (no-op)
pub trait ToBaseValue {
    fn to_base_value(self) -> BaseValue;
}

// Owned wrappers → BaseValue
impl ToBaseValue for MapString {
    fn to_base_value(self) -> BaseValue {
        BaseValue::StringValue(self)
    }
}
impl ToBaseValue for MapBoolean {
    fn to_base_value(self) -> BaseValue {
        BaseValue::BooleanValue(self)
    }
}
impl ToBaseValue for MapInteger {
    fn to_base_value(self) -> BaseValue {
        BaseValue::IntegerValue(self)
    }
}
impl ToBaseValue for MapEnumValue {
    fn to_base_value(self) -> BaseValue {
        BaseValue::EnumValue(self)
    }
}
impl ToBaseValue for MapBytes {
    fn to_base_value(self) -> BaseValue {
        BaseValue::BytesValue(self)
    }
}

// References to wrappers → BaseValue (clone as needed)
impl ToBaseValue for &MapString {
    fn to_base_value(self) -> BaseValue {
        BaseValue::StringValue(self.clone())
    }
}
impl ToBaseValue for &MapBoolean {
    fn to_base_value(self) -> BaseValue {
        BaseValue::BooleanValue(self.clone())
    }
}
impl ToBaseValue for &MapInteger {
    fn to_base_value(self) -> BaseValue {
        BaseValue::IntegerValue(self.clone())
    }
}
impl ToBaseValue for &MapEnumValue {
    fn to_base_value(self) -> BaseValue {
        BaseValue::EnumValue(self.clone())
    }
}
impl ToBaseValue for &MapBytes {
    fn to_base_value(self) -> BaseValue {
        BaseValue::BytesValue(self.clone())
    }
}

// Primitives → BaseValue
impl ToBaseValue for &str {
    fn to_base_value(self) -> BaseValue {
        BaseValue::StringValue(MapString(self.to_string()))
    }
}
impl ToBaseValue for String {
    fn to_base_value(self) -> BaseValue {
        BaseValue::StringValue(MapString(self))
    }
}
impl ToBaseValue for bool {
    fn to_base_value(self) -> BaseValue {
        BaseValue::BooleanValue(MapBoolean(self))
    }
}
impl ToBaseValue for i64 {
    fn to_base_value(self) -> BaseValue {
        BaseValue::IntegerValue(MapInteger(self))
    }
}

// Identity conversions
impl ToBaseValue for BaseValue {
    #[inline]
    fn to_base_value(self) -> BaseValue {
        self
    }
}
impl ToBaseValue for &BaseValue {
    #[inline]
    fn to_base_value(self) -> BaseValue {
        self.clone()
    }
}

// ===============================
// 🧰 Convenience conversions (wrappers <-> primitives)
// These do NOT convert to BaseValue; they’re general ergonomics that don’t
// conflict with the ToBaseValue API.
// ===============================

// MapString
impl From<String> for MapString {
    #[inline]
    fn from(value: String) -> Self {
        MapString(value)
    }
}
impl From<&str> for MapString {
    #[inline]
    fn from(value: &str) -> Self {
        MapString(value.to_owned())
    }
}

// MapBoolean
impl From<bool> for MapBoolean {
    #[inline]
    fn from(value: bool) -> Self {
        MapBoolean(value)
    }
}

// MapInteger <-> i64
impl From<i64> for MapInteger {
    #[inline]
    fn from(value: i64) -> Self {
        MapInteger(value)
    }
}
impl From<MapInteger> for i64 {
    #[inline]
    fn from(value: MapInteger) -> Self {
        value.0
    }
}
