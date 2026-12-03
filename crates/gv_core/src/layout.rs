//! Binary-layout probe for snapshot schema fingerprints ([`crate::registry::type_fingerprint`]).
//!
//! Drives a type's `Deserialize` impl with a recording, non-self-describing deserializer and
//! returns the requests it makes (`struct{a,b}`, `f32`, `seq`, `enum{A,B}`...): what a positional
//! format such as postcard depends on, including the field order that JSON schemas lose.
//! Sequences, maps and options are explored with one element, enums with their first variant (the
//! schema covers the others); depth and size are capped, so recursive types terminate.
use serde::de::{
    self, DeserializeOwned, DeserializeSeed, Deserializer, EnumAccess, IntoDeserializer, MapAccess, SeqAccess, VariantAccess, Visitor,
};
use std::fmt;

const MAX_DEPTH: usize = 12;
const MAX_NODES: usize = 4096;

/// The layout trace of `T` (deterministic, identical on every platform).
pub(crate) fn trace<T: DeserializeOwned>() -> String {
    let mut p = Probe { out: String::new(), nodes: 0, depth: 0 };
    // Safety net only: a Deserialize impl that panics on probe values must not take the engine down.
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = T::deserialize(&mut p);
    }));
    if r.is_err() {
        p.out.push_str("<panicked>");
    }
    p.out
}

#[derive(Debug)]
struct Stop;
impl fmt::Display for Stop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("layout probe")
    }
}
impl std::error::Error for Stop {}
impl de::Error for Stop {
    fn custom<M: fmt::Display>(_: M) -> Self {
        Stop
    }
}

struct Probe {
    out: String,
    nodes: usize,
    depth: usize,
}

impl Probe {
    fn rec(&mut self, s: &str) -> Result<(), Stop> {
        if self.nodes >= MAX_NODES {
            return Err(Stop);
        }
        self.nodes += 1;
        self.out.push_str(s);
        self.out.push(';');
        Ok(())
    }
    fn deep(&self) -> bool {
        self.depth >= MAX_DEPTH
    }
    /// Runs `f` one level deeper. The outermost value is never handed back (the probe reports an
    /// error once it has been read), so a custom `Deserialize` impl stops right after reading its
    /// data instead of acting on probe values (logging, rebuilding caches...).
    fn nest<R>(&mut self, f: impl FnOnce(&mut Self) -> Result<R, Stop>) -> Result<R, Stop> {
        let outer = self.depth == 0;
        self.depth += 1;
        let r = f(self);
        self.depth -= 1;
        if outer { r.and(Err(Stop)) } else { r }
    }
}

macro_rules! prim {
    ($($method:ident $tag:literal $visit:ident $val:expr;)*) => {$(
        fn $method<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Stop> {
            self.rec($tag)?;
            v.$visit($val)
        }
    )*};
}

impl<'de> Deserializer<'de> for &mut Probe {
    type Error = Stop;
    fn is_human_readable(&self) -> bool {
        false
    }
    fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Stop> {
        self.rec("any")?;
        Err(Stop)
    }
    prim! {
        deserialize_bool "bool" visit_bool false;
        deserialize_i8 "i8" visit_i8 0;
        deserialize_i16 "i16" visit_i16 0;
        deserialize_i32 "i32" visit_i32 0;
        deserialize_i64 "i64" visit_i64 0;
        deserialize_i128 "i128" visit_i128 0;
        deserialize_u8 "u8" visit_u8 0;
        deserialize_u16 "u16" visit_u16 0;
        deserialize_u32 "u32" visit_u32 0;
        deserialize_u64 "u64" visit_u64 0;
        deserialize_u128 "u128" visit_u128 0;
        deserialize_f32 "f32" visit_f32 0.0;
        deserialize_f64 "f64" visit_f64 0.0;
        deserialize_char "char" visit_char 'a';
        deserialize_str "str" visit_str "";
        deserialize_string "str" visit_str "";
        deserialize_bytes "bytes" visit_bytes &[];
        deserialize_byte_buf "bytes" visit_bytes &[];
        deserialize_identifier "ident" visit_u32 0;
    }
    fn deserialize_unit<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Stop> {
        self.rec("unit")?;
        v.visit_unit()
    }
    fn deserialize_unit_struct<V: Visitor<'de>>(self, _: &'static str, v: V) -> Result<V::Value, Stop> {
        self.rec("unit")?;
        v.visit_unit()
    }
    fn deserialize_ignored_any<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Stop> {
        self.rec("ignored")?;
        v.visit_unit()
    }
    fn deserialize_option<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Stop> {
        self.rec("option")?;
        if self.deep() {
            return v.visit_none();
        }
        self.nest(|p| v.visit_some(p))
    }
    fn deserialize_newtype_struct<V: Visitor<'de>>(self, _: &'static str, v: V) -> Result<V::Value, Stop> {
        self.rec("newtype")?;
        self.nest(|p| v.visit_newtype_struct(p))
    }
    fn deserialize_seq<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Stop> {
        self.rec("seq")?;
        let left = usize::from(!self.deep());
        self.nest(|p| v.visit_seq(Elems { p, left }))
    }
    fn deserialize_tuple<V: Visitor<'de>>(self, len: usize, v: V) -> Result<V::Value, Stop> {
        self.rec(&format!("tuple{len}"))?;
        self.nest(|p| v.visit_seq(Elems { p, left: len }))
    }
    fn deserialize_tuple_struct<V: Visitor<'de>>(self, _: &'static str, len: usize, v: V) -> Result<V::Value, Stop> {
        self.deserialize_tuple(len, v)
    }
    fn deserialize_map<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Stop> {
        self.rec("map")?;
        let left = usize::from(!self.deep());
        self.nest(|p| v.visit_map(Entries { p, left }))
    }
    fn deserialize_struct<V: Visitor<'de>>(self, _: &'static str, fields: &'static [&'static str], v: V) -> Result<V::Value, Stop> {
        self.rec(&format!("struct{{{}}}", fields.join(",")))?;
        if self.deep() {
            return Err(Stop);
        }
        self.nest(|p| v.visit_seq(Elems { p, left: fields.len() }))
    }
    fn deserialize_enum<V: Visitor<'de>>(self, _: &'static str, variants: &'static [&'static str], v: V) -> Result<V::Value, Stop> {
        self.rec(&format!("enum{{{}}}", variants.join(",")))?;
        if self.deep() {
            return Err(Stop);
        }
        self.nest(|p| v.visit_enum(Variant { p }))
    }
}

struct Elems<'a> {
    p: &'a mut Probe,
    left: usize,
}
impl<'de> SeqAccess<'de> for Elems<'_> {
    type Error = Stop;
    fn next_element_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>, Stop> {
        if self.left == 0 {
            return Ok(None);
        }
        self.left -= 1;
        seed.deserialize(&mut *self.p).map(Some)
    }
    fn size_hint(&self) -> Option<usize> {
        Some(self.left)
    }
}

struct Entries<'a> {
    p: &'a mut Probe,
    left: usize,
}
impl<'de> MapAccess<'de> for Entries<'_> {
    type Error = Stop;
    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>, Stop> {
        if self.left == 0 {
            return Ok(None);
        }
        seed.deserialize(&mut *self.p).map(Some)
    }
    fn next_value_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<T::Value, Stop> {
        self.left = self.left.saturating_sub(1);
        seed.deserialize(&mut *self.p)
    }
}

struct Variant<'a> {
    p: &'a mut Probe,
}
impl<'de, 'a> EnumAccess<'de> for Variant<'a> {
    type Error = Stop;
    type Variant = Variant<'a>;
    fn variant_seed<S: DeserializeSeed<'de>>(self, seed: S) -> Result<(S::Value, Self), Stop> {
        let v = seed.deserialize(IntoDeserializer::<Stop>::into_deserializer(0u32))?;
        Ok((v, self))
    }
}
impl<'de> VariantAccess<'de> for Variant<'_> {
    type Error = Stop;
    fn unit_variant(self) -> Result<(), Stop> {
        Ok(())
    }
    fn newtype_variant_seed<S: DeserializeSeed<'de>>(self, seed: S) -> Result<S::Value, Stop> {
        seed.deserialize(self.p)
    }
    fn tuple_variant<V: Visitor<'de>>(self, len: usize, v: V) -> Result<V::Value, Stop> {
        self.p.rec(&format!("tuple{len}"))?;
        v.visit_seq(Elems { p: self.p, left: len })
    }
    fn struct_variant<V: Visitor<'de>>(self, fields: &'static [&'static str], v: V) -> Result<V::Value, Stop> {
        self.p.rec(&format!("struct{{{}}}", fields.join(",")))?;
        v.visit_seq(Elems { p: self.p, left: fields.len() })
    }
}

#[cfg(test)]
mod tests {
    use super::trace;
    use serde::Deserialize;

    #[derive(Deserialize)]
    #[allow(dead_code)]
    struct A {
        x: f32,
        y: Option<u8>,
    }
    #[derive(Deserialize)]
    #[allow(dead_code)]
    struct B {
        y: Option<u8>,
        x: f32,
    }
    #[derive(Deserialize)]
    #[allow(dead_code)]
    enum Tree {
        Leaf,
        Node(Box<Tree>, Vec<Tree>),
    }

    #[test]
    fn field_order_is_part_of_the_trace() {
        assert_eq!(trace::<A>(), "struct{x,y};f32;option;u8;");
        assert_ne!(trace::<A>(), trace::<B>());
    }

    #[test]
    fn recursive_types_terminate() {
        assert_eq!(trace::<Tree>(), "enum{Leaf,Node};");
        assert!(trace::<Vec<Vec<Option<Box<Vec<u8>>>>>>().starts_with("seq;seq;option;seq;u8;"));
    }
}
