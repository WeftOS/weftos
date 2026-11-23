//! Small typed accessors over a JSON object that report [`Rejection`]s with the manifest classes.

use serde_json::{Map, Value};

use super::{Class, Rejection};
use crate::evidence::is_id;

pub(super) type Check<T> = Result<T, Rejection>;

/// A borrowed JSON object with required (`x`) and optional (`x_opt`) typed readers.
/// A JSON `null` counts as absent.
#[derive(Clone, Copy)]
pub(super) struct Fields<'a>(&'a Map<String, Value>);

fn shape(msg: String) -> Rejection {
    Rejection::new(Class::Shape, msg)
}

pub(super) fn id_of<'a>(v: &'a Value, what: &str) -> Check<&'a str> {
    let s = v
        .as_str()
        .ok_or_else(|| shape(format!("`{what}` is not a string")))?;
    if is_id(s) {
        Ok(s)
    } else {
        Err(Rejection::new(
            Class::Text,
            format!("`{what}` is not a valid id"),
        ))
    }
}

/// A 1 to `max` character string with no control characters.
pub(super) fn label_of<'a>(v: &'a Value, what: &str, max: usize) -> Check<&'a str> {
    let s = v
        .as_str()
        .ok_or_else(|| shape(format!("`{what}` is not a string")))?;
    let n = s.chars().count();
    if n == 0 || n > max || s.chars().any(char::is_control) {
        return Err(Rejection::new(
            Class::Text,
            format!("`{what}` must be 1 to {max} characters with no control characters"),
        ));
    }
    Ok(s)
}

/// A lowercase slug of 1 to 64 characters from `a-z`, `0-9` and `_`.
pub(super) fn slug_of<'a>(v: &'a Value, what: &str) -> Check<&'a str> {
    let s = label_of(v, what, 64)?;
    if s.chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        Ok(s)
    } else {
        Err(Rejection::new(
            Class::Text,
            format!("`{what}` must be a lowercase slug"),
        ))
    }
}

pub(super) fn num_of(v: &Value, what: &str) -> Check<f64> {
    v.as_f64()
        .ok_or_else(|| shape(format!("`{what}` is not a number")))
}

/// A number in the closed range `[lo, hi]`.
pub(super) fn num_in(v: &Value, what: &str, lo: f64, hi: f64) -> Check<f64> {
    let n = num_of(v, what)?;
    if n >= lo && n <= hi {
        Ok(n)
    } else {
        Err(Rejection::new(
            Class::Range,
            format!("`{what}` outside [{lo}, {hi}]"),
        ))
    }
}

/// A number in the half-open range `(0, hi]`.
pub(super) fn num_pos(v: &Value, what: &str, hi: f64) -> Check<f64> {
    let n = num_of(v, what)?;
    if n > 0.0 && n <= hi {
        Ok(n)
    } else {
        Err(Rejection::new(
            Class::Range,
            format!("`{what}` outside (0, {hi}]"),
        ))
    }
}

pub(super) fn uint_of(v: &Value, what: &str, max: u64) -> Check<u64> {
    let n = v
        .as_u64()
        .ok_or_else(|| shape(format!("`{what}` is not an unsigned integer")))?;
    if n <= max {
        Ok(n)
    } else {
        Err(Rejection::new(
            Class::Range,
            format!("`{what}` above {max}"),
        ))
    }
}

pub(super) fn bool_of(v: &Value, what: &str) -> Check<bool> {
    v.as_bool()
        .ok_or_else(|| shape(format!("`{what}` is not a boolean")))
}

pub(super) fn arr_of<'a>(v: &'a Value, what: &str, max: usize) -> Check<&'a [Value]> {
    let a = v
        .as_array()
        .ok_or_else(|| shape(format!("`{what}` is not an array")))?;
    if a.len() > max {
        return Err(Rejection::new(
            Class::Range,
            format!("`{what}` has more than {max} entries"),
        ));
    }
    Ok(a)
}

pub(super) fn enum_of<'a>(v: &'a Value, what: &str, allowed: &[&str]) -> Check<&'a str> {
    let s = v
        .as_str()
        .ok_or_else(|| shape(format!("`{what}` is not a string")))?;
    if allowed.contains(&s) {
        Ok(s)
    } else {
        Err(shape(format!(
            "`{what}` must be one of {}",
            allowed.join(", ")
        )))
    }
}

/// Three numbers each within `+-bound`.
pub(super) fn vec3_of(v: &Value, what: &str, bound: f64) -> Check<[f64; 3]> {
    let a = v
        .as_array()
        .filter(|a| a.len() == 3)
        .ok_or_else(|| shape(format!("`{what}` is not an array of 3 numbers")))?;
    let mut out = [0.0; 3];
    for (slot, item) in out.iter_mut().zip(a) {
        *slot = num_in(item, what, -bound, bound)?;
    }
    Ok(out)
}

impl<'a> Fields<'a> {
    pub(super) fn new(map: &'a Map<String, Value>) -> Self {
        Self(map)
    }

    pub(super) fn has(&self, key: &str) -> bool {
        self.opt(key).is_some()
    }

    pub(super) fn opt(&self, key: &str) -> Option<&'a Value> {
        self.0.get(key).filter(|v| !v.is_null())
    }

    pub(super) fn req(&self, key: &str) -> Check<&'a Value> {
        self.opt(key)
            .ok_or_else(|| shape(format!("`{key}` is required")))
    }

    pub(super) fn id(&self, key: &str) -> Check<&'a str> {
        id_of(self.req(key)?, key)
    }

    pub(super) fn id_opt(&self, key: &str) -> Check<Option<&'a str>> {
        self.opt(key).map(|v| id_of(v, key)).transpose()
    }

    pub(super) fn label(&self, key: &str, max: usize) -> Check<&'a str> {
        label_of(self.req(key)?, key, max)
    }

    /// A string of any length (the line cap bounds it), used for encoded data.
    pub(super) fn raw_str(&self, key: &str) -> Check<&'a str> {
        self.req(key)?
            .as_str()
            .ok_or_else(|| shape(format!("`{key}` is not a string")))
    }

    pub(super) fn label_opt(&self, key: &str, max: usize) -> Check<Option<&'a str>> {
        self.opt(key).map(|v| label_of(v, key, max)).transpose()
    }

    pub(super) fn slug_opt(&self, key: &str) -> Check<Option<&'a str>> {
        self.opt(key).map(|v| slug_of(v, key)).transpose()
    }

    pub(super) fn num_in(&self, key: &str, lo: f64, hi: f64) -> Check<f64> {
        num_in(self.req(key)?, key, lo, hi)
    }

    pub(super) fn num_in_opt(&self, key: &str, lo: f64, hi: f64) -> Check<Option<f64>> {
        self.opt(key).map(|v| num_in(v, key, lo, hi)).transpose()
    }

    pub(super) fn num_pos(&self, key: &str, hi: f64) -> Check<f64> {
        num_pos(self.req(key)?, key, hi)
    }

    pub(super) fn num_pos_opt(&self, key: &str, hi: f64) -> Check<Option<f64>> {
        self.opt(key).map(|v| num_pos(v, key, hi)).transpose()
    }

    pub(super) fn uint(&self, key: &str, max: u64) -> Check<u64> {
        uint_of(self.req(key)?, key, max)
    }

    pub(super) fn uint_opt(&self, key: &str, max: u64) -> Check<Option<u64>> {
        self.opt(key).map(|v| uint_of(v, key, max)).transpose()
    }

    pub(super) fn boolean(&self, key: &str) -> Check<bool> {
        bool_of(self.req(key)?, key)
    }

    pub(super) fn boolean_opt(&self, key: &str) -> Check<Option<bool>> {
        self.opt(key).map(|v| bool_of(v, key)).transpose()
    }

    pub(super) fn array(&self, key: &str, max: usize) -> Check<&'a [Value]> {
        arr_of(self.req(key)?, key, max)
    }

    pub(super) fn array_opt(&self, key: &str, max: usize) -> Check<Option<&'a [Value]>> {
        self.opt(key).map(|v| arr_of(v, key, max)).transpose()
    }

    pub(super) fn one_of(&self, key: &str, allowed: &[&str]) -> Check<&'a str> {
        enum_of(self.req(key)?, key, allowed)
    }

    pub(super) fn one_of_opt(&self, key: &str, allowed: &[&str]) -> Check<Option<&'a str>> {
        self.opt(key).map(|v| enum_of(v, key, allowed)).transpose()
    }

    pub(super) fn vec3(&self, key: &str, bound: f64) -> Check<[f64; 3]> {
        vec3_of(self.req(key)?, key, bound)
    }

    pub(super) fn object(&self, key: &str) -> Check<Fields<'a>> {
        self.sub(self.req(key)?, key)
    }

    pub(super) fn object_opt(&self, key: &str) -> Check<Option<Fields<'a>>> {
        self.opt(key).map(|v| self.sub(v, key)).transpose()
    }

    fn sub(&self, v: &'a Value, key: &str) -> Check<Fields<'a>> {
        v.as_object()
            .map(Fields::new)
            .ok_or_else(|| shape(format!("`{key}` is not an object")))
    }
}
