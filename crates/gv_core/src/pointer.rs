//! One value out of a serializable thing by its JSON pointer (RFC 6901), without writing the
//! rest of it out.
//!
//! [`read`] gives what `serde_json::to_value(v)?.pointer(p)` gives, and costs what lies on the
//! path: a field, an entry or an element that is not on it is not visited, however large it
//! is. For code that reads one number of a component in every frame
//! ([`World::get_json_at`](crate::World::get_json_at)).
use serde::ser::{self, Serialize};
use serde_json::{Map, Value};
use std::fmt;

/// Why a value could not be read (what `serde_json::to_value` would refuse on the path).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl ser::Error for Error {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        Error(msg.to_string())
    }
}

/// The value at `pointer` inside `v` as JSON: `""` is all of it, `"/a/0"` element 0 of field
/// `a` (`~1` stands for `/` and `~0` for `~` in a name). None when nothing is there.
pub fn read<T: Serialize + ?Sized>(v: &T, pointer: &str) -> Result<Option<Value>, Error> {
    if pointer.is_empty() {
        return whole(v).map(Some);
    }
    if !pointer.starts_with('/') {
        return Ok(None);
    }
    let path: Vec<String> = pointer.split('/').skip(1).map(|t| t.replace("~1", "/").replace("~0", "~")).collect();
    at(v, &path)
}

fn whole<T: Serialize + ?Sized>(v: &T) -> Result<Value, Error> {
    serde_json::to_value(v).map_err(|e| Error(e.to_string()))
}

/// What is at `path` inside `v`.
fn at<T: Serialize + ?Sized>(v: &T, path: &[String]) -> Result<Option<Value>, Error> {
    if path.is_empty() { whole(v).map(Some) } else { v.serialize(Reader { path }) }
}

/// An index as `serde_json::Value::pointer` reads one: digits, no sign, no leading zero.
fn index_of(token: &str) -> Option<usize> {
    if token.starts_with('+') || (token.starts_with('0') && token.len() != 1) {
        return None;
    }
    token.parse().ok()
}

/// Looks for what is at `path` (never empty) in the value it is given.
struct Reader<'a> {
    path: &'a [String],
}

impl<'a> Reader<'a> {
    fn first(&self) -> &'a str {
        &self.path[0]
    }
    fn rest(&self) -> &'a [String] {
        &self.path[1..]
    }
    /// The list `variant` wraps: `{variant: [..]}`.
    fn list_in(self, variant: &str) -> List<'a> {
        if self.first() != variant {
            List { want: None, rest: &[], index: 0, found: None, all: None }
        } else if self.rest().is_empty() {
            List { want: None, rest: &[], index: 0, found: None, all: Some(Vec::new()) }
        } else {
            Reader { path: self.rest() }.list()
        }
    }
    fn list(self) -> List<'a> {
        List { want: index_of(self.first()), rest: self.rest(), index: 0, found: None, all: None }
    }
    fn fields(self) -> Fields<'a> {
        Fields { want: Some(self.first()), rest: self.rest(), hit: false, found: None, all: None, key: None }
    }
}

/// A scalar has nothing inside it.
macro_rules! nothing_inside {
    ($($method:ident: $t:ty),*) => {
        $(fn $method(self, _: $t) -> Result<Self::Ok, Error> { Ok(None) })*
    };
}

impl<'a> ser::Serializer for Reader<'a> {
    type Ok = Option<Value>;
    type Error = Error;
    type SerializeSeq = List<'a>;
    type SerializeTuple = List<'a>;
    type SerializeTupleStruct = List<'a>;
    type SerializeTupleVariant = List<'a>;
    type SerializeMap = Fields<'a>;
    type SerializeStruct = Fields<'a>;
    type SerializeStructVariant = Fields<'a>;

    nothing_inside!(
        serialize_bool: bool, serialize_i8: i8, serialize_i16: i16, serialize_i32: i32, serialize_i64: i64, serialize_i128: i128,
        serialize_u8: u8, serialize_u16: u16, serialize_u32: u32, serialize_u64: u64, serialize_u128: u128,
        serialize_f32: f32, serialize_f64: f64, serialize_char: char, serialize_str: &str
    );
    fn collect_str<T: fmt::Display + ?Sized>(self, _: &T) -> Result<Self::Ok, Error> {
        Ok(None)
    }
    /// Bytes are a list of numbers in JSON.
    fn serialize_bytes(self, v: &[u8]) -> Result<Self::Ok, Error> {
        Ok(if self.path.len() == 1 { index_of(self.first()).and_then(|i| v.get(i)).map(|b| Value::from(*b)) } else { None })
    }
    fn serialize_none(self) -> Result<Self::Ok, Error> {
        Ok(None)
    }
    fn serialize_some<T: Serialize + ?Sized>(self, v: &T) -> Result<Self::Ok, Error> {
        v.serialize(self)
    }
    fn serialize_unit(self) -> Result<Self::Ok, Error> {
        Ok(None)
    }
    fn serialize_unit_struct(self, _: &'static str) -> Result<Self::Ok, Error> {
        Ok(None)
    }
    fn serialize_unit_variant(self, _: &'static str, _: u32, _: &'static str) -> Result<Self::Ok, Error> {
        Ok(None)
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(self, _: &'static str, v: &T) -> Result<Self::Ok, Error> {
        v.serialize(self)
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        v: &T,
    ) -> Result<Self::Ok, Error> {
        if self.first() == variant { at(v, self.rest()) } else { Ok(None) }
    }
    fn serialize_seq(self, _: Option<usize>) -> Result<List<'a>, Error> {
        Ok(self.list())
    }
    fn serialize_tuple(self, _: usize) -> Result<List<'a>, Error> {
        Ok(self.list())
    }
    fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<List<'a>, Error> {
        Ok(self.list())
    }
    fn serialize_tuple_variant(self, _: &'static str, _: u32, variant: &'static str, _: usize) -> Result<List<'a>, Error> {
        Ok(self.list_in(variant))
    }
    fn serialize_map(self, _: Option<usize>) -> Result<Fields<'a>, Error> {
        Ok(self.fields())
    }
    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Fields<'a>, Error> {
        Ok(self.fields())
    }
    fn serialize_struct_variant(self, _: &'static str, _: u32, variant: &'static str, _: usize) -> Result<Fields<'a>, Error> {
        Ok(if self.first() != variant {
            Fields { want: None, rest: &[], hit: false, found: None, all: None, key: None }
        } else if self.rest().is_empty() {
            Fields { want: None, rest: &[], hit: false, found: None, all: Some(Map::new()), key: None }
        } else {
            Reader { path: self.rest() }.fields()
        })
    }
}

/// The elements of a list: the one at index `want` is read on, the others are passed by. With
/// `all`, every element is kept (the list is what was asked for: the content of a variant).
struct List<'a> {
    want: Option<usize>,
    rest: &'a [String],
    index: usize,
    found: Option<Value>,
    all: Option<Vec<Value>>,
}

impl List<'_> {
    fn element<T: Serialize + ?Sized>(&mut self, v: &T) -> Result<(), Error> {
        if let Some(all) = &mut self.all {
            all.push(whole(v)?);
        } else if self.want == Some(self.index) {
            self.found = at(v, self.rest)?;
        }
        self.index += 1;
        Ok(())
    }
    fn done(self) -> Result<Option<Value>, Error> {
        Ok(match self.all {
            Some(all) => Some(Value::Array(all)),
            None => self.found,
        })
    }
}

macro_rules! list_of {
    ($($tr:ident: $method:ident),*) => {
        $(impl ser::$tr for List<'_> {
            type Ok = Option<Value>;
            type Error = Error;
            fn $method<T: Serialize + ?Sized>(&mut self, v: &T) -> Result<(), Error> {
                self.element(v)
            }
            fn end(self) -> Result<Self::Ok, Error> {
                self.done()
            }
        })*
    };
}
list_of!(SerializeSeq: serialize_element, SerializeTuple: serialize_element, SerializeTupleStruct: serialize_field, SerializeTupleVariant: serialize_field);

/// The fields of a struct or the entries of a map: the one called `want` is read on, the
/// others are passed by. With `all`, every one is kept (the content of a variant).
struct Fields<'a> {
    want: Option<&'a str>,
    rest: &'a [String],
    /// The key of the entry whose value comes next is the wanted one.
    hit: bool,
    found: Option<Value>,
    all: Option<Map<String, Value>>,
    /// With `all`: the key of the entry whose value comes next.
    key: Option<String>,
}

impl Fields<'_> {
    fn field<T: Serialize + ?Sized>(&mut self, key: &str, v: &T) -> Result<(), Error> {
        if let Some(all) = &mut self.all {
            all.insert(key.to_string(), whole(v)?);
        } else if self.want == Some(key) {
            self.found = at(v, self.rest)?;
        }
        Ok(())
    }
    fn done(self) -> Result<Option<Value>, Error> {
        Ok(match self.all {
            Some(all) => Some(Value::Object(all)),
            None => self.found,
        })
    }
}

impl ser::SerializeMap for Fields<'_> {
    type Ok = Option<Value>;
    type Error = Error;
    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), Error> {
        if self.all.is_some() {
            self.key = Some(key.serialize(Key { want: None })?.1);
        } else {
            self.hit = match self.want {
                Some(want) => key.serialize(Key { want: Some(want) })?.0,
                None => false,
            };
        }
        Ok(())
    }
    fn serialize_value<T: Serialize + ?Sized>(&mut self, v: &T) -> Result<(), Error> {
        if let Some(all) = &mut self.all {
            all.insert(self.key.take().unwrap_or_default(), whole(v)?);
        } else if self.hit {
            self.hit = false;
            self.found = at(v, self.rest)?;
        }
        Ok(())
    }
    fn end(self) -> Result<Self::Ok, Error> {
        self.done()
    }
}

macro_rules! fields_of {
    ($($tr:ident),*) => {
        $(impl ser::$tr for Fields<'_> {
            type Ok = Option<Value>;
            type Error = Error;
            fn serialize_field<T: Serialize + ?Sized>(&mut self, key: &'static str, v: &T) -> Result<(), Error> {
                self.field(key, v)
            }
            fn end(self) -> Result<Self::Ok, Error> {
                self.done()
            }
        })*
    };
}
fields_of!(SerializeStruct, SerializeStructVariant);

/// The key of a map entry as JSON has it (a string; numbers and booleans in their text form):
/// whether it is the wanted one, and, when none is wanted, the key itself.
struct Key<'a> {
    want: Option<&'a str>,
}

impl Key<'_> {
    fn text(self, key: &str) -> Result<(bool, String), Error> {
        Ok(match self.want {
            Some(want) => (want == key, String::new()),
            None => (false, key.to_string()),
        })
    }
    fn refused<T>(self) -> Result<T, Error> {
        Err(Error("key must be a string".to_string()))
    }
}

macro_rules! key_as_text {
    ($($method:ident: $t:ty),*) => {
        $(fn $method(self, v: $t) -> Result<Self::Ok, Error> { self.text(&v.to_string()) })*
    };
}

impl ser::Serializer for Key<'_> {
    type Ok = (bool, String);
    type Error = Error;
    type SerializeSeq = ser::Impossible<Self::Ok, Error>;
    type SerializeTuple = ser::Impossible<Self::Ok, Error>;
    type SerializeTupleStruct = ser::Impossible<Self::Ok, Error>;
    type SerializeTupleVariant = ser::Impossible<Self::Ok, Error>;
    type SerializeMap = ser::Impossible<Self::Ok, Error>;
    type SerializeStruct = ser::Impossible<Self::Ok, Error>;
    type SerializeStructVariant = ser::Impossible<Self::Ok, Error>;

    key_as_text!(
        serialize_bool: bool, serialize_i8: i8, serialize_i16: i16, serialize_i32: i32, serialize_i64: i64, serialize_i128: i128,
        serialize_u8: u8, serialize_u16: u16, serialize_u32: u32, serialize_u64: u64, serialize_u128: u128, serialize_char: char
    );
    fn serialize_str(self, v: &str) -> Result<Self::Ok, Error> {
        self.text(v)
    }
    fn serialize_unit_variant(self, _: &'static str, _: u32, variant: &'static str) -> Result<Self::Ok, Error> {
        self.text(variant)
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(self, _: &'static str, v: &T) -> Result<Self::Ok, Error> {
        v.serialize(self)
    }
    fn serialize_f32(self, _: f32) -> Result<Self::Ok, Error> {
        self.refused()
    }
    fn serialize_f64(self, _: f64) -> Result<Self::Ok, Error> {
        self.refused()
    }
    fn serialize_bytes(self, _: &[u8]) -> Result<Self::Ok, Error> {
        self.refused()
    }
    fn serialize_none(self) -> Result<Self::Ok, Error> {
        self.refused()
    }
    fn serialize_some<T: Serialize + ?Sized>(self, _: &T) -> Result<Self::Ok, Error> {
        self.refused()
    }
    fn serialize_unit(self) -> Result<Self::Ok, Error> {
        self.refused()
    }
    fn serialize_unit_struct(self, _: &'static str) -> Result<Self::Ok, Error> {
        self.refused()
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(self, _: &'static str, _: u32, _: &'static str, _: &T) -> Result<Self::Ok, Error> {
        self.refused()
    }
    fn serialize_seq(self, _: Option<usize>) -> Result<Self::SerializeSeq, Error> {
        self.refused()
    }
    fn serialize_tuple(self, _: usize) -> Result<Self::SerializeTuple, Error> {
        self.refused()
    }
    fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Self::SerializeTupleStruct, Error> {
        self.refused()
    }
    fn serialize_tuple_variant(self, _: &'static str, _: u32, _: &'static str, _: usize) -> Result<Self::SerializeTupleVariant, Error> {
        self.refused()
    }
    fn serialize_map(self, _: Option<usize>) -> Result<Self::SerializeMap, Error> {
        self.refused()
    }
    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Self::SerializeStruct, Error> {
        self.refused()
    }
    fn serialize_struct_variant(self, _: &'static str, _: u32, _: &'static str, _: usize) -> Result<Self::SerializeStructVariant, Error> {
        self.refused()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Serialize;
    use std::collections::BTreeMap;

    #[derive(Serialize)]
    enum Kind {
        Unit,
        New(f32),
        Pair(u8, String),
        Named { x: f32, list: Vec<u8> },
    }

    #[derive(Serialize)]
    struct Wrapped(Vec<i32>);

    #[derive(Serialize)]
    struct Inner {
        #[serde(rename = "a/b")]
        slash: u8,
        #[serde(rename = "m~n")]
        tilde: u8,
        opt: Option<[f32; 2]>,
        none: Option<u8>,
        nan: f32,
    }

    #[derive(Serialize)]
    struct Outer {
        n: f32,
        text: String,
        list: Vec<Inner>,
        map: BTreeMap<String, Kind>,
        by_number: BTreeMap<u32, bool>,
        tuple: (u8, &'static str, Wrapped),
        kinds: Vec<Kind>,
        #[serde(flatten)]
        more: BTreeMap<String, Value>,
        unit: (),
    }

    fn outer() -> Outer {
        let inner = |i: u8| Inner { slash: i, tilde: i + 1, opt: Some([0.5, f32::from(i)]), none: None, nan: f32::NAN };
        Outer {
            n: 1.5,
            text: "x".repeat(40),
            list: vec![inner(1), inner(2)],
            map: [
                ("u", Kind::Unit),
                ("n", Kind::New(2.5)),
                ("p", Kind::Pair(3, "q".into())),
                ("s", Kind::Named { x: 4.0, list: vec![5, 6] }),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
            by_number: [(7, true), (10, false)].into_iter().collect(),
            tuple: (9, "t", Wrapped(vec![-1, -2])),
            kinds: vec![Kind::Unit, Kind::New(0.25), Kind::Pair(1, "z".into()), Kind::Named { x: 0.0, list: vec![] }],
            more: [("extra".to_string(), serde_json::json!({"deep": [1, {"er": null}]}))].into_iter().collect(),
            unit: (),
        }
    }

    /// Every pointer that leads somewhere in the JSON form, and each of them broken in a few
    /// ways: `read` gives what `to_value().pointer()` gives.
    #[test]
    fn read_gives_what_the_whole_value_has_at_the_pointer() {
        let v = outer();
        let json = serde_json::to_value(&v).unwrap();
        let mut pointers = vec![String::new()];
        let mut stack = vec![(String::new(), &json)];
        while let Some((at, value)) = stack.pop() {
            let children: Vec<(String, &Value)> = match value {
                Value::Object(o) => o.iter().map(|(k, c)| (k.replace('~', "~0").replace('/', "~1"), c)).collect(),
                Value::Array(a) => a.iter().enumerate().map(|(i, c)| (i.to_string(), c)).collect(),
                _ => Vec::new(),
            };
            for (token, child) in children {
                let p = format!("{at}/{token}");
                pointers.push(p.clone());
                stack.push((p, child));
            }
        }
        assert!(pointers.len() > 60, "{}", pointers.len());
        let mut checked = 0;
        for p in &pointers {
            let mut tried = vec![
                p.clone(),
                format!("{p}/0"),
                format!("{p}/x"),
                format!("{p}/"),
                format!("{p}/00"),
                format!("{p}/+1"),
                format!("{p}/-1"),
            ];
            tried.push(p.trim_start_matches('/').to_string());
            if let Some(cut) = p.rfind('/') {
                tried.push(format!("{}/nothing{}", &p[..cut], &p[cut..]));
                tried.push(format!("{}/99", &p[..cut]));
            }
            for t in tried {
                let got = read(&v, &t).unwrap_or_else(|e| panic!("{t}: {e}"));
                assert_eq!(got.as_ref(), json.pointer(&t), "at '{t}'");
                checked += 1;
            }
        }
        assert!(checked > 500, "{checked}");
        // spot checks, so that the comparison above is not two wrongs
        assert_eq!(read(&v, "/n").unwrap(), Some(serde_json::json!(1.5)));
        assert_eq!(read(&v, "/list/1/a~1b").unwrap(), Some(serde_json::json!(2)));
        assert_eq!(read(&v, "/list/0/m~0n").unwrap(), Some(serde_json::json!(2)));
        assert_eq!(read(&v, "/list/1/opt/1").unwrap(), Some(serde_json::json!(2.0)));
        assert_eq!(read(&v, "/list/0/nan").unwrap(), Some(Value::Null));
        assert_eq!(read(&v, "/map/s/Named/list/1").unwrap(), Some(serde_json::json!(6)));
        assert_eq!(read(&v, "/map/p/Pair").unwrap(), Some(serde_json::json!([3, "q"])));
        assert_eq!(read(&v, "/kinds/3/Named").unwrap(), Some(serde_json::json!({"x": 0.0, "list": []})));
        assert_eq!(read(&v, "/by_number/10").unwrap(), Some(serde_json::json!(false)));
        assert_eq!(read(&v, "/tuple/2/1").unwrap(), Some(serde_json::json!(-2)));
        assert_eq!(read(&v, "/extra/deep/1/er").unwrap(), Some(Value::Null));
        assert_eq!(read(&v, "/map/u/Unit").unwrap(), None);
        assert_eq!(read(&v, "n").unwrap(), None);
    }

    /// What is not on the path is not visited: a field that cannot be written out at all (its
    /// `Serialize` fails) does not stop the read of its neighbour, and is refused when asked for.
    #[test]
    fn read_does_not_visit_what_is_off_the_path() {
        struct Never;
        impl Serialize for Never {
            fn serialize<S: ser::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
                Err(ser::Error::custom("visited"))
            }
        }
        #[derive(Serialize)]
        struct Both {
            level: f32,
            heavy: Never,
            list: (Never, u8),
            map: BTreeMap<&'static str, Option<Never>>,
        }
        let v = Both { level: 0.5, heavy: Never, list: (Never, 3), map: [("a", Some(Never)), ("b", None)].into_iter().collect() };
        assert!(serde_json::to_value(&v).is_err());
        assert_eq!(read(&v, "/level").unwrap(), Some(serde_json::json!(0.5)));
        assert_eq!(read(&v, "/list/1").unwrap(), Some(serde_json::json!(3)));
        assert_eq!(read(&v, "/map/b").unwrap(), Some(Value::Null));
        assert_eq!(read(&v, "/nothing").unwrap(), None);
        for p in ["", "/heavy", "/list", "/list/0", "/map", "/map/a"] {
            assert_eq!(read(&v, p), Err(Error("visited".into())), "{p}");
        }
    }
}
