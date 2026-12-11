//! Type registry: every component and resource is known by a stable, namespaced NAME
//! (`"core.Transform2D"`, `"physics.RigidBody"`, `"mymod.Fuel"`). The NAME is the only identity
//! that ever leaves Rust: saves, Lua, MCP and scene files all use it. Never persist TypeIds.
use crate::store::{DynStore, ErasedStore, Store};
use schemars::{JsonSchema, Schema};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    any::TypeId,
    borrow::Cow,
    collections::{BTreeMap, HashMap},
    hash::{BuildHasherDefault, Hasher},
    sync::{Arc, OnceLock},
};

/// A component: plain data + serde + schemars. `NAME` is the stable identifier.
///
/// Layout contract: binary snapshots (postcard) are positional, so adding, removing, reordering
/// or retyping a field — or inserting an enum variant — changes the layout, and
/// `#[serde(default)]` does NOT make old binary data readable (it only helps JSON). Every
/// snapshot (format 2; format-1 images carry none and load unchecked) records a layout
/// fingerprint per column; a load whose fingerprint differs from this build's is refused with an
/// error naming the column instead of being misdecoded.
pub trait Component: Serialize + DeserializeOwned + JsonSchema + 'static {
    const NAME: &'static str;
    /// Invariants serde cannot express (ranges, odd numbers...). Checked on every reflected write
    /// (`entity.spawn/set/patch`, Lua, scenes) and on every row loaded from a snapshot. Return a
    /// message saying what is wrong and what to do instead. Default: no extra checks.
    fn check_invariants(&self) -> Result<(), String> {
        Ok(())
    }
}

/// Singleton simulation data (physics state, RNG, fixed dt...). Serialized with snapshots and
/// hashed. `Default` is used when a snapshot predates the resource. Same layout contract as
/// [`Component`].
pub trait Resource: Serialize + DeserializeOwned + JsonSchema + Default + 'static {
    const NAME: &'static str;
    /// `false` for large opaque state (e.g. the rapier world) that must not be dumped as JSON by
    /// `world.resource`; expose it through dedicated API methods instead.
    const INSPECT: bool = true;
    /// `true`: the resource is left out of world images (binary and JSON, so of state hashes)
    /// while it equals its `Default` (compared by its binary bytes), and an image without it
    /// restores it to `Default` without a restore note. For a resource most worlds leave at its
    /// default: registering one changes no image or hash of a world that does not use it.
    const SPARSE: bool = false;
    /// Invariants serde cannot express. Checked by `world.set_resource`, scene resource patches,
    /// snapshot import/restore and save loads. Default: no extra checks.
    fn check_invariants(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Clone)]
pub struct ComponentInfo {
    pub name: Arc<str>,
    pub rust_type: Option<(TypeId, &'static str)>,
    pub doc: Arc<str>,
    pub(crate) schema: Arc<dyn Fn() -> Schema + Send + Sync>,
    pub(crate) new_store: Arc<dyn Fn() -> Box<dyn ErasedStore> + Send + Sync>,
    pub(crate) layout: Option<fn() -> u64>,
    pub(crate) trace: Option<fn() -> LayoutTrace>,
    pub(crate) fingerprint: Arc<OnceLock<Option<u64>>>,
}

impl ComponentInfo {
    pub fn schema(&self) -> Schema {
        (self.schema)()
    }
    /// Layout fingerprint written next to the column in binary snapshots (see
    /// [`type_fingerprint`]). `None` for runtime-defined (Lua) components: their binary column
    /// stores JSON text, which is self-describing.
    pub fn schema_fingerprint(&self) -> Option<u64> {
        *self.fingerprint.get_or_init(|| self.layout.map(|f| f()))
    }
    /// The trace behind the fingerprint (see [`layout_trace`]); `None` for runtime-defined
    /// components. Computed on each call: meant for tests and tools.
    pub fn layout_trace(&self) -> Option<LayoutTrace> {
        self.trace.map(|f| f())
    }
}

pub(crate) type ResSer = fn(&dyn std::any::Any) -> &dyn erased_serde::Serialize;
pub(crate) type ResDe = fn(&mut dyn erased_serde::Deserializer) -> Result<Box<dyn std::any::Any>, erased_serde::Error>;
pub(crate) type ResDefault = fn() -> Box<dyn std::any::Any>;
pub(crate) type ResCheck = fn(&dyn std::any::Any) -> Result<(), String>;

#[derive(Clone)]
pub struct ResourceInfo {
    pub name: &'static str,
    pub doc: Arc<str>,
    pub type_id: TypeId,
    pub inspect: bool,
    /// [`Resource::SPARSE`].
    pub sparse: bool,
    pub(crate) ser: ResSer,
    pub(crate) de: ResDe,
    pub(crate) default: ResDefault,
    pub(crate) check: ResCheck,
    pub(crate) schema: Arc<dyn Fn() -> Schema + Send + Sync>,
    pub(crate) layout: fn() -> u64,
    pub(crate) trace: fn() -> LayoutTrace,
    pub(crate) fingerprint: Arc<OnceLock<u64>>,
    /// The binary bytes of `Default` (a sparse resource's, computed once).
    pub(crate) default_bytes: Arc<OnceLock<Vec<u8>>>,
}

impl ResourceInfo {
    /// A sparse resource whose binary bytes are `bytes` is at its default: images leave it out.
    pub(crate) fn left_out(&self, bytes: &[u8]) -> bool {
        self.sparse
            && bytes
                == self
                    .default_bytes
                    .get_or_init(|| postcard::to_stdvec((self.ser)((self.default)().as_ref())).unwrap_or_default())
                    .as_slice()
    }
    pub fn schema(&self) -> Schema {
        (self.schema)()
    }
    /// Layout fingerprint written next to the resource in binary snapshots (see [`type_fingerprint`]).
    pub fn schema_fingerprint(&self) -> u64 {
        *self.fingerprint.get_or_init(self.layout)
    }
    /// The trace behind the fingerprint (see [`layout_trace`]). Computed on each call.
    pub fn layout_trace(&self) -> LayoutTrace {
        (self.trace)()
    }
}

/// Stable 64-bit fingerprint of `T`'s binary (postcard) layout: its canonical JSON schema (see
/// [`schema_fingerprint`]) plus the trace of `Deserialize` requests a positional format sees,
/// which adds the field order the schema loses and reads every variant of every enum to its end,
/// along each path a hand-written impl takes by the tags it read (see [`layout_trace`]). Rust
/// type renames and moves, doc comments, numeric bounds
/// (`#[schemars(range(..))]`), validators, `#[serde(default)]`, `deny_unknown_fields`, newtype
/// wrappers (`Option<Meters>` as well), sets versus sequences and whether identical types are
/// one type or two do not change it; added, removed, reordered, renamed or retyped fields and
/// enum variants do, and so do field aliases and `length`/`regex` attributes on fields whose type
/// schemars inlines (it drops them on a field of a named type; see `NON_LAYOUT_KEYWORDS`).
/// Identical on every platform.
pub fn type_fingerprint<T: DeserializeOwned + JsonSchema>() -> u64 {
    let schema = schemars::SchemaGenerator::default().into_root_schema_for::<T>();
    let mut out = canon_schema(schema.as_value());
    out.push(b'|');
    out.extend(crate::layout::trace::<T>().as_bytes());
    crate::snapshot::fnv1a(&out)
}

/// The layout trace behind [`type_fingerprint`]: what a positional format reads (`struct{a,b}`,
/// `f32`, `@0` for an enum type listed after the main stream with each variant's content...).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayoutTrace {
    pub text: String,
    /// Every variant of every enum and the value itself were read to their end under every value
    /// set they accept, nothing was cut short. When `false`, a layout change past the gap
    /// (marked `!` or `|<truncated>` in `text`) can go unnoticed: the schema sees neither field
    /// order nor variant order. The engine's tests require `true` for every registered type.
    /// Complete is not exhaustive: variants are not read in every combination (the limits are
    /// listed in the `gv_core::layout` docs).
    pub complete: bool,
}

/// [`LayoutTrace`] of `T` (see `gv_core::layout` for the format and its limits).
pub fn layout_trace<T: DeserializeOwned>() -> LayoutTrace {
    let r = crate::layout::report::<T>();
    LayoutTrace { text: r.text, complete: r.complete }
}

/// Stable 64-bit fingerprint of a JSON schema in canonical form: documentation keywords,
/// numeric bounds and other validation-only keywords removed (`description`, `title`,
/// `default`, `minimum`, `required`, `not`...), string formats and nullability dropped (`email`,
/// `Option`: the trace has the `option` tag), object keys and unit-variant names sorted, and the
/// whole schema written as its minimal graph (see `canon_schema`): definitions that read the
/// same are one, whether reached through a newtype, a cycle or a copy. Without recursion this
/// takes time linear in the schema's size (times a log). Every node that reaches a recursion
/// (on a cycle or above one, inline or defined) takes that per round of refinement, as many
/// rounds as the longest chain of such nodes that read alike: quadratic for a long chain of
/// alike nodes above a recursion.
pub fn schema_fingerprint(schema: &Schema) -> u64 {
    crate::snapshot::fnv1a(&canon_schema(schema.as_value()))
}

/// Schema keywords that do not describe the data layout: documentation, the numeric bounds
/// `#[schemars(range(..))]` emits (they only validate input; schemars also adds `minimum: 0` to
/// every unsigned integer), `not` (`NonZeroI32` is an `i32` that is `not` 0), and `required`
/// (`#[serde(default)]`, `Option`), whose order was the only field order a schema keeps: the
/// trace has it. A boolean `additionalProperties` (`deny_unknown_fields`) is dropped too, and so
/// is `format` on strings (`#[schemars(email)]`, `url`). Integer width and signedness stay in
/// `format` (`uint8`, `int64`...). `uniqueItems` (sets) is dropped: a set is a sequence in
/// postcard. String and array constraints are kept: a custom schema can be told apart only by
/// them (an `Entity` is a string with a `pattern` but a u64 in postcard), and
/// `minItems`/`maxItems` carry fixed array lengths, so `#[schemars(length(..))]` and `regex` do
/// change the fingerprint.
const NON_LAYOUT_KEYWORDS: &[&str] = &[
    "$schema",
    "$id",
    "$comment",
    "title",
    "description",
    "default",
    "examples",
    "deprecated",
    "readOnly",
    "writeOnly",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "required",
    "uniqueItems",
    "not",
];

/// The definition a `$ref` names: `(section, name)` for `#/$defs/<name>` or
/// `#/definitions/<name>` (the name a JSON-pointer segment, unescaped); `None` for any other ref.
fn ref_target(r: &str) -> Option<(&'static str, String)> {
    let (section, seg) =
        if let Some(seg) = r.strip_prefix("#/$defs/") { ("$defs", seg) } else { ("definitions", r.strip_prefix("#/definitions/")?) };
    if seg.contains('/') {
        return None;
    }
    let bytes = seg.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%'
            && let (Some(h), Some(l)) = (bytes.get(i + 1).and_then(|b| hex(*b)), bytes.get(i + 2).and_then(|b| hex(*b)))
        {
            decoded.push((h * 16 + l) as u8);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    Some((section, String::from_utf8_lossy(&decoded).replace("~1", "/").replace("~0", "~")))
}

fn layout_key(k: &str, v: &Value) -> bool {
    !NON_LAYOUT_KEYWORDS.contains(&k) && k != "$defs" && k != "definitions" && !(k == "additionalProperties" && v.is_boolean())
}

/// Marks where a node's label refers to its next subschema (JSON text never holds a raw NUL).
const KID: u8 = 0;

/// The canonical form of a schema: its minimal graph. Every (sub)schema is a node holding its
/// layout keywords (written canonically, subschemas marked [`KID`]) and edges to its subschemas;
/// a `$ref` is an edge to the definition it names (`"#"`: the root). Nodes that read the same
/// all the way down, through any recursion, are merged (partition refinement), and the merged
/// nodes are written in breadth-first order from the root, each edge as `#n`. So a definition
/// used twice and two identical definitions, a newtype's definition and the type inside it,
/// how far a recursion is unrolled and the order or names of definitions all give the same
/// bytes. The graph is built without recursion (any depth fits the stack), and the parts that
/// reach no cycle are merged bottom-up, in time and space linear in the schema (times a log).
/// The nodes that reach a cycle (on it or above it) are refined in rounds of that cost, as
/// many as the longest chain of such nodes that read alike until their ends.
fn canon_schema(root: &Value) -> Vec<u8> {
    let mut g = SchemaGraph { root, nodes: Vec::new(), defs: BTreeMap::new(), work: Vec::new() };
    let start = g.node(Item::Schema(root));
    g.build();
    g.write(start)
}

enum SchemaNode {
    /// Not built yet (none is left after [`SchemaGraph::build`]).
    Pending,
    /// A `$ref`, an `Option` or a definition: the same as the node it names.
    Alias(usize),
    Node {
        label: Vec<u8>,
        kids: Vec<usize>,
    },
}

/// A schema to build a node for. Nothing is copied from the input but unit-variant names.
#[derive(Clone)]
enum Item<'a> {
    Schema(&'a Value),
    /// An object schema read with changes (see [`View`]).
    View(View<'a>),
    /// Unit variants merged into one string `enum` (their names).
    Units(Vec<Value>),
}

/// An object schema as the canon reads it: `null` dropped from its `type` list and `enum` (an
/// inline `Option`), and the unit variants among its `oneOf`/`anyOf` alternatives merged into
/// one first alternative (the key, their names, the other alternatives).
#[derive(Clone)]
struct View<'a> {
    map: &'a serde_json::Map<String, Value>,
    no_null: bool,
    merged: Option<(&'a str, Vec<Value>, Vec<&'a Value>)>,
}

impl<'a> View<'a> {
    fn of(map: &'a serde_json::Map<String, Value>) -> Self {
        View { map, no_null: false, merged: None }
    }
    /// Plain data under `k` as read (`type` and `enum` without `null` in an `Option`).
    fn plain(&self, k: &str) -> Option<Cow<'a, Value>> {
        let x = self.map.get(k)?;
        match (self.no_null, k, x) {
            (true, "type", Value::Array(types)) => {
                let rest: Vec<Value> = types.iter().filter(|t| *t != "null").cloned().collect();
                Some(Cow::Owned(if let [one] = rest.as_slice() { one.clone() } else { Value::Array(rest) }))
            }
            (true, "enum", Value::Array(e)) => Some(Cow::Owned(Value::Array(e.iter().filter(|x| !x.is_null()).cloned().collect()))),
            _ => Some(Cow::Borrowed(x)),
        }
    }
}

struct SchemaGraph<'a> {
    root: &'a Value,
    nodes: Vec<SchemaNode>,
    /// Definitions by section and name (the root is node 0, never named).
    defs: BTreeMap<(&'static str, String), usize>,
    /// Nodes to build and the schema each stands for.
    work: Vec<(usize, Item<'a>)>,
}

impl<'a> SchemaGraph<'a> {
    fn push(&mut self, n: SchemaNode) -> usize {
        self.nodes.push(n);
        self.nodes.len() - 1
    }

    /// A node for `item`, built later by [`SchemaGraph::build`].
    fn node(&mut self, item: Item<'a>) -> usize {
        let id = self.push(SchemaNode::Pending);
        self.work.push((id, item));
        id
    }

    /// Builds the nodes on the work stack, and those they add.
    fn build(&mut self) {
        while let Some((id, item)) = self.work.pop() {
            self.nodes[id] = self.make(item);
        }
    }

    fn make(&mut self, item: Item<'a>) -> SchemaNode {
        match item {
            Item::Schema(Value::Object(m)) => self.make_object(View::of(m)),
            Item::View(v) => self.make_object(v),
            Item::Schema(other) => {
                let mut label = Vec::new();
                canon_plain(other, &mut label);
                SchemaNode::Node { label, kids: Vec::new() }
            }
            Item::Units(names) => {
                // `{"type": "string", "enum": [names]}`, which holds no subschema.
                let mut m = serde_json::Map::new();
                m.insert("type".into(), Value::String("string".into()));
                m.insert("enum".into(), Value::Array(names));
                Self::object(&View::of(&m), &mut |_| None)
            }
        }
    }

    /// The node for an object schema read as `v`.
    fn make_object(&mut self, v: View<'a>) -> SchemaNode {
        if let Some(r) = v.map.get("$ref").and_then(Value::as_str) {
            if r == "#" {
                return SchemaNode::Alias(0);
            }
            let root = self.root;
            if let Some((section, name)) = ref_target(r)
                && let Some(def) = root.get(section).and_then(|d| d.get(&name))
            {
                let key = (section, name);
                if let Some(&id) = self.defs.get(&key) {
                    return SchemaNode::Alias(id);
                }
                let id = self.node(Item::Schema(def));
                self.defs.insert(key, id);
                return SchemaNode::Alias(id);
            }
        }
        if let Some(inner) = optional(&v) {
            // `Option<T>` reads as `T` (inline `type: [.., "null"]` or a `$ref`, one level or
            // several): the trace records the `option` tag.
            return SchemaNode::Alias(self.node(inner));
        }
        let v = match merge_unit_variants(&v) {
            Some(Item::Units(names)) => return self.make(Item::Units(names)),
            Some(Item::View(merged)) => merged,
            _ => v,
        };
        Self::object(&v, &mut |item| Some(self.node(item)))
    }

    /// The node for object schema `v`; `kid` makes the node of a subschema (`None`: there is
    /// none to make, which only a schema holding no subschema can say).
    fn object<'v>(v: &View<'v>, kid: &mut dyn FnMut(Item<'v>) -> Option<usize>) -> SchemaNode {
        let m = v.map;
        let mut keys: Vec<&String> = m.iter().filter(|(k, x)| layout_key(k, x)).map(|(k, _)| k).collect();
        keys.sort();
        // A string's `format` (`email`, `uri`, `uuid`...) only validates; a number's carries its width.
        let string = v.plain("type").is_some_and(|t| *t == "string");
        let (mut label, mut kids) = (vec![b'{'], Vec::new());
        let edge = |label: &mut Vec<u8>, kids: &mut Vec<usize>, id: Option<usize>| {
            label.push(KID);
            kids.extend(id);
        };
        for k in keys {
            if string && k == "format" {
                continue;
            }
            canon_plain(&Value::String(k.clone()), &mut label);
            label.push(b':');
            let x = &m[k];
            match (k.as_str(), &v.merged) {
                // the merged unit variants first, then the other alternatives
                (_, Some((key, names, rest))) if *key == k.as_str() => {
                    label.push(b'[');
                    edge(&mut label, &mut kids, kid(Item::Units(names.clone())));
                    label.push(b',');
                    for &alt in rest {
                        edge(&mut label, &mut kids, kid(Item::Schema(alt)));
                        label.push(b',');
                    }
                    label.push(b']');
                }
                // name → schema maps
                ("properties" | "patternProperties" | "dependentSchemas", _) => match x {
                    Value::Object(props) => {
                        let mut names: Vec<&String> = props.keys().collect();
                        names.sort();
                        label.push(b'{');
                        for n in names {
                            canon_plain(&Value::String(n.clone()), &mut label);
                            label.push(b':');
                            edge(&mut label, &mut kids, kid(Item::Schema(&props[n])));
                            label.push(b',');
                        }
                        label.push(b'}');
                    }
                    other => canon_plain(other, &mut label),
                },
                // a set of values
                ("enum", _) => match v.plain(k).as_deref() {
                    Some(Value::Array(items)) => {
                        let mut vals: Vec<Vec<u8>> = items
                            .iter()
                            .map(|i| {
                                let mut b = Vec::new();
                                canon_plain(i, &mut b);
                                b
                            })
                            .collect();
                        vals.sort();
                        vals.dedup();
                        label.push(b'[');
                        for b in vals {
                            label.extend(b);
                            label.push(b',');
                        }
                        label.push(b']');
                    }
                    other => canon_plain(other.unwrap_or(x), &mut label),
                },
                // plain data
                ("const" | "type" | "format", _) => canon_plain(&v.plain(k).unwrap_or(Cow::Borrowed(x)), &mut label),
                // subschemas (single or arrays of them)
                _ => match x {
                    Value::Array(items) => {
                        label.push(b'[');
                        for i in items {
                            edge(&mut label, &mut kids, kid(Item::Schema(i)));
                            label.push(b',');
                        }
                        label.push(b']');
                    }
                    other => edge(&mut label, &mut kids, kid(Item::Schema(other))),
                },
            }
            label.push(b',');
        }
        label.push(b'}');
        SchemaNode::Node { label, kids }
    }

    /// The minimal graph reachable from `start`, written in breadth-first order.
    fn write(&self, start: usize) -> Vec<u8> {
        const EMPTY: &[u8] = b"{}";
        // Concrete nodes (and one stand-in for alias cycles) with their edges resolved. Each
        // node's target past aliases is found once: a walk ends at a node, a node whose target
        // is known, or a node on the walk itself (a cycle of aliases, which reads as `{}`).
        let n = self.nodes.len();
        let empty = n;
        const UNSEEN: usize = usize::MAX;
        const ON_WALK: usize = usize::MAX - 1;
        let mut tgt = vec![UNSEEN; n];
        let mut walk = Vec::new();
        for s in 0..n {
            let mut id = s;
            let t = loop {
                match tgt.get(id).copied() {
                    None | Some(ON_WALK) => break empty,
                    Some(UNSEEN) => {}
                    Some(t) => break t,
                }
                match &self.nodes[id] {
                    SchemaNode::Node { .. } => break id,
                    SchemaNode::Pending => break empty,
                    SchemaNode::Alias(next) => {
                        tgt[id] = ON_WALK;
                        walk.push(id);
                        id = *next;
                    }
                }
            };
            for w in walk.drain(..) {
                tgt[w] = t;
            }
            if tgt[s] == UNSEEN {
                tgt[s] = t;
            }
        }
        let resolve = |id: usize| tgt.get(id).copied().unwrap_or(empty);
        let label = |id: usize| match self.nodes.get(id) {
            Some(SchemaNode::Node { label, .. }) => label.as_slice(),
            _ => EMPTY,
        };
        let kids = |id: usize| -> Vec<usize> {
            match self.nodes.get(id) {
                Some(SchemaNode::Node { kids, .. }) => kids.iter().map(|k| resolve(*k)).collect(),
                _ => Vec::new(),
            }
        };
        let all: Vec<usize> = (0..=n).filter(|&i| i == empty || matches!(self.nodes[i], SchemaNode::Node { .. })).collect();
        let edges: BTreeMap<usize, Vec<usize>> = all.iter().map(|&i| (i, kids(i))).collect();
        // Classes of nodes that read the same all the way down. A node that reaches no cycle
        // reads as a finite tree: its class follows from its label and its kids' classes,
        // found bottom-up (kids first, Kahn's order). The others (never the same as one of
        // those) are refined in rounds from their labels, split by their kids' classes until
        // stable; a round costs linear time, and the rounds are as many as the longest chain of
        // such nodes that read alike until their ends.
        let mut class: BTreeMap<usize, usize> = BTreeMap::new();
        let mut preds: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        let mut left: BTreeMap<usize, usize> = BTreeMap::new();
        for &i in &all {
            left.insert(i, edges[&i].len());
            for &k in &edges[&i] {
                preds.entry(k).or_default().push(i);
            }
        }
        let mut ready: Vec<usize> = all.iter().copied().filter(|i| left[i] == 0).collect();
        let mut trees: BTreeMap<(&[u8], Vec<usize>), usize> = BTreeMap::new();
        while let Some(i) = ready.pop() {
            let sig = (label(i), edges[&i].iter().map(|k| class[k]).collect());
            let len = trees.len();
            class.insert(i, *trees.entry(sig).or_insert(len));
            for &p in preds.get(&i).map_or(&[][..], Vec::as_slice) {
                let l = left.get_mut(&p).expect("every node counted");
                *l -= 1;
                if *l == 0 {
                    ready.push(p);
                }
            }
        }
        let base = trees.len();
        let cyclic: Vec<usize> = all.iter().copied().filter(|i| !class.contains_key(i)).collect();
        let mut by_label: BTreeMap<&[u8], usize> = BTreeMap::new();
        for &i in &cyclic {
            let len = by_label.len();
            class.insert(i, base + *by_label.entry(label(i)).or_insert(len));
        }
        let mut count = by_label.len();
        while !cyclic.is_empty() {
            let mut sigs: BTreeMap<(usize, Vec<usize>), usize> = BTreeMap::new();
            let mut next = Vec::with_capacity(cyclic.len());
            for &i in &cyclic {
                let sig = (class[&i], edges[&i].iter().map(|k| class[k]).collect());
                let len = sigs.len();
                next.push(base + *sigs.entry(sig).or_insert(len));
            }
            for (&i, c) in cyclic.iter().zip(next) {
                class.insert(i, c);
            }
            if sigs.len() == count {
                break;
            }
            count = sigs.len();
        }
        // Breadth-first numbering of the classes from the root, one representative each.
        let mut num: BTreeMap<usize, usize> = BTreeMap::new();
        let mut order: Vec<usize> = Vec::new();
        let first = resolve(start);
        num.insert(class[&first], 0);
        order.push(first);
        let mut i = 0;
        while let Some(&rep) = order.get(i) {
            for k in &edges[&rep] {
                if let std::collections::btree_map::Entry::Vacant(e) = num.entry(class[k]) {
                    e.insert(order.len());
                    order.push(*k);
                }
            }
            i += 1;
        }
        let mut out = Vec::new();
        for rep in order {
            let mut ks = edges[&rep].iter();
            for &b in label(rep) {
                if b == KID {
                    let k = ks.next().map_or(usize::MAX, |k| num[&class[k]]);
                    out.extend(format!("#{k}").as_bytes());
                } else {
                    out.push(b);
                }
            }
            out.push(b'\n');
        }
        out
    }
}

/// The schema of `T` when `v` is that of an `Option<T>`: `anyOf`/`oneOf` of `T` and
/// `{"type": "null"}`, or a `type` list holding `"null"` (also dropped from an `enum`).
fn optional<'a>(v: &View<'a>) -> Option<Item<'a>> {
    let m = v.map;
    let null_only = |v: &Value| {
        v.as_object().is_some_and(|o| o.get("type").is_some_and(|t| t == "null") && o.iter().all(|(k, x)| k == "type" || !layout_key(k, x)))
    };
    for key in ["anyOf", "oneOf"] {
        if let Some(Value::Array(alts)) = m.get(key)
            && v.merged.is_none()
            && alts.len() == 2
            && m.iter().all(|(k, x)| k == key || !layout_key(k, x))
        {
            match (null_only(&alts[0]), null_only(&alts[1])) {
                (false, true) => return Some(Item::Schema(&alts[0])),
                (true, false) => return Some(Item::Schema(&alts[1])),
                _ => {}
            }
        }
    }
    let Some(Value::Array(types)) = m.get("type") else { return None };
    if v.no_null || !types.iter().any(|t| t == "null") || types.iter().all(|t| t == "null") {
        return None;
    }
    Some(Item::View(View { no_null: true, ..v.clone() }))
}

/// Unit variants are one string alternative of an enum's `oneOf`, or several (`const`, when some
/// carry doc comments; schemars lists the undocumented ones first): merged into one sorted
/// `enum`, so doc comments do not matter (the trace keeps the variant order).
fn merge_unit_variants<'a>(v: &View<'a>) -> Option<Item<'a>> {
    fn names(v: &Value) -> Option<Vec<Value>> {
        let m = v.as_object()?;
        if m.iter().any(|(k, x)| layout_key(k, x) && !matches!(k.as_str(), "type" | "const" | "enum")) {
            return None;
        }
        if m.get("type").is_some_and(|t| t != "string") {
            return None;
        }
        match (m.get("const"), m.get("enum")) {
            (Some(c @ Value::String(_)), None) => Some(vec![c.clone()]),
            (None, Some(Value::Array(a))) if a.iter().all(Value::is_string) => Some(a.clone()),
            _ => None,
        }
    }
    let m = v.map;
    if v.merged.is_some() {
        return None;
    }
    let (key, alts) =
        ["oneOf", "anyOf"].into_iter().find_map(|k| m.get_key_value(k).and_then(|(k, a)| Some((k.as_str(), a.as_array()?))))?;
    let (mut units, mut rest) = (Vec::new(), Vec::new());
    for alt in alts {
        match names(alt) {
            Some(n) => units.extend(n),
            None => rest.push(alt),
        }
    }
    if units.is_empty() {
        return None;
    }
    if rest.is_empty() && !m.iter().any(|(k, x)| k != key && layout_key(k, x)) {
        return Some(Item::Units(units));
    }
    Some(Item::View(View { merged: Some((key, units, rest)), ..v.clone() }))
}

/// Canonical JSON of plain data: sorted object keys, arrays in order.
fn canon_plain(v: &Value, out: &mut Vec<u8>) {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            out.push(b'{');
            for k in keys {
                canon_plain(&Value::String(k.clone()), out);
                out.push(b':');
                canon_plain(&m[k], out);
                out.push(b',');
            }
            out.push(b'}');
        }
        Value::Array(a) => {
            out.push(b'[');
            for x in a {
                canon_plain(x, out);
                out.push(b',');
            }
            out.push(b']');
        }
        other => out.extend(other.to_string().as_bytes()),
    }
}

/// A map keyed by `TypeId`. Never iterated (the order of `TypeId`s is not the same in two
/// builds), only looked up: every `store`, `runtime` and `events` call is one lookup, several
/// in every system of every tick.
pub(crate) type TypeMap<V> = HashMap<TypeId, V, BuildHasherDefault<TypeIdHasher>>;

/// The hasher of a [`TypeMap`]: a `TypeId` is a hash already (it writes one `u64`), so it is
/// taken as it is; hashing it again cost more than the rest of the lookup.
#[derive(Clone, Copy, Default)]
pub(crate) struct TypeIdHasher(u64);

impl Hasher for TypeIdHasher {
    fn write(&mut self, bytes: &[u8]) {
        // Not what `TypeId` writes today; kept right for any key: every byte counts.
        for b in bytes {
            self.0 = self.0.rotate_left(8) ^ u64::from(*b);
        }
    }
    fn write_u64(&mut self, v: u64) {
        self.0 = v;
    }
    fn finish(&self) -> u64 {
        self.0
    }
}

/// Registry of component and resource types. Owned by the [`crate::World`]; types can be
/// registered at any time (plugins at build, Lua mods at load).
#[derive(Clone, Default)]
pub struct Registry {
    pub(crate) components: Vec<ComponentInfo>,
    pub(crate) by_name: BTreeMap<Arc<str>, usize>,
    pub(crate) by_type: TypeMap<usize>,
    pub(crate) resources: Vec<ResourceInfo>,
    pub(crate) res_by_name: BTreeMap<&'static str, usize>,
}

fn res_ser<R: Resource>(a: &dyn std::any::Any) -> &dyn erased_serde::Serialize {
    a.downcast_ref::<R>().expect("resource type mismatch") as &dyn erased_serde::Serialize
}
fn res_de<R: Resource>(d: &mut dyn erased_serde::Deserializer) -> Result<Box<dyn std::any::Any>, erased_serde::Error> {
    Ok(Box::new(erased_serde::deserialize::<R>(d)?))
}
fn res_default<R: Resource>() -> Box<dyn std::any::Any> {
    Box::new(R::default())
}
fn res_check<R: Resource>(a: &dyn std::any::Any) -> Result<(), String> {
    a.downcast_ref::<R>().map_or(Ok(()), R::check_invariants)
}

/// Result of a registration: the dense index, and whether it was newly added.
pub(crate) struct Registered {
    pub index: usize,
    pub new: bool,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a Rust component type. Idempotent for the same type; panics if a *different*
    /// type already uses the name (two plugins fighting over a name is a bug to fix, not hide).
    pub(crate) fn register<T: Component>(&mut self, doc: &str) -> Registered {
        if let Some(&index) = self.by_type.get(&TypeId::of::<T>()) {
            return Registered { index, new: false };
        }
        assert!(
            !self.by_name.contains_key(T::NAME),
            "component name '{}' is already registered by another type; pick a unique namespaced NAME",
            T::NAME
        );
        let index = self.components.len();
        self.components.push(ComponentInfo {
            name: T::NAME.into(),
            rust_type: Some((TypeId::of::<T>(), std::any::type_name::<T>())),
            doc: doc.into(),
            schema: Arc::new(|| schemars::SchemaGenerator::default().into_root_schema_for::<T>()),
            new_store: Arc::new(|| Box::new(Store::<T>::default()) as Box<dyn ErasedStore>),
            layout: Some(type_fingerprint::<T>),
            trace: Some(layout_trace::<T>),
            fingerprint: Arc::default(),
        });
        self.by_name.insert(T::NAME.into(), index);
        self.by_type.insert(TypeId::of::<T>(), index);
        Registered { index, new: true }
    }

    /// Runtime-defined component (e.g. declared by a Lua mod) holding JSON matching `schema`.
    pub(crate) fn register_dynamic(&mut self, name: &str, doc: &str, schema: serde_json::Value) -> Result<Registered, String> {
        if let Some(&index) = self.by_name.get(name) {
            if self.components[index].rust_type.is_some() {
                return Err(format!("component name '{name}' is already registered by a Rust type"));
            }
            return Ok(Registered { index, new: false });
        }
        let schema = Schema::try_from(schema).map_err(|e| format!("schema for '{name}' must be a JSON object or bool: {e}"))?;
        let index = self.components.len();
        self.components.push(ComponentInfo {
            name: name.into(),
            rust_type: None,
            doc: doc.into(),
            schema: Arc::new(move || schema.clone()),
            new_store: Arc::new(|| Box::new(DynStore::default()) as Box<dyn ErasedStore>),
            layout: None,
            trace: None,
            fingerprint: Arc::default(),
        });
        self.by_name.insert(name.into(), index);
        Ok(Registered { index, new: true })
    }

    pub(crate) fn register_resource<R: Resource>(&mut self, doc: &str) -> Registered {
        if let Some(index) = self.resources.iter().position(|r| r.type_id == TypeId::of::<R>()) {
            return Registered { index, new: false };
        }
        assert!(!self.res_by_name.contains_key(R::NAME), "resource name '{}' registered twice", R::NAME);
        let index = self.resources.len();
        self.resources.push(ResourceInfo {
            name: R::NAME,
            doc: doc.into(),
            type_id: TypeId::of::<R>(),
            inspect: R::INSPECT,
            sparse: R::SPARSE,
            ser: res_ser::<R>,
            de: res_de::<R>,
            default: res_default::<R>,
            check: res_check::<R>,
            schema: Arc::new(|| schemars::SchemaGenerator::default().into_root_schema_for::<R>()),
            layout: type_fingerprint::<R>,
            trace: layout_trace::<R>,
            fingerprint: Arc::default(),
            default_bytes: Arc::default(),
        });
        self.res_by_name.insert(R::NAME, index);
        Registered { index, new: true }
    }

    /// Component names in sorted (deterministic) order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.by_name.keys().map(|k| &**k)
    }
    pub fn info(&self, name: &str) -> Option<&ComponentInfo> {
        self.by_name.get(name).map(|&i| &self.components[i])
    }
    pub fn resource_names(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.res_by_name.keys().copied()
    }
    pub fn resource_info(&self, name: &str) -> Option<&ResourceInfo> {
        self.res_by_name.get(name).map(|&i| &self.resources[i])
    }

    /// Up to 5 registered component names close to `name` (for "did you mean" errors).
    pub fn similar_components(&self, name: &str) -> Vec<String> {
        similar(name, self.names())
    }

    /// `{ "<name>": { "doc", "schema" } }` for agent discovery; `debug` adds `rust_type` (an
    /// implementation detail, never a stable identifier).
    pub fn schemas_json(&self, filter: Option<&[String]>, debug: bool) -> serde_json::Value {
        let mut out = serde_json::Map::new();
        for (name, &i) in &self.by_name {
            if filter.is_some_and(|f| !f.iter().any(|n| n == &**name)) {
                continue;
            }
            let c = &self.components[i];
            let mut v = serde_json::json!({ "doc": &*c.doc, "schema": (c.schema)() });
            if debug {
                v["rust_type"] = serde_json::json!(c.rust_type.map(|t| t.1));
            }
            out.insert(name.to_string(), v);
        }
        serde_json::Value::Object(out)
    }
}

/// "Did you mean" candidates for `needle`, best first (at most 5). Case-insensitive. A candidate
/// matches when it is a typo away (optimal-string-alignment distance, so a swapped letter counts
/// once, of at most a third of the shorter name and at least 1), when one name contains the other
/// (for names of 3+ characters), or, weakest, when both end in the same `.verb` (`phys.step` →
/// `sim.step`). Unrelated names are not suggested. A needle of any length costs its length per
/// candidate and no more: the distance is worked out only for a candidate that can be near.
pub fn similar<'a>(needle: &str, candidates: impl Iterator<Item = &'a str>) -> Vec<String> {
    let n = needle.to_ascii_lowercase();
    let chars = n.chars().count();
    let verb = n.rsplit_once('.').map(|(_, v)| v).filter(|v| !v.is_empty());
    let mut scored: Vec<(u8, usize, usize, &str)> = candidates
        .filter_map(|c| {
            let cl = c.to_ascii_lowercase();
            let other = cl.chars().count();
            let shorter = chars.min(other);
            let allowed = (shorter / 3).max(1);
            // The distance is at least the difference of the lengths.
            let near = chars.abs_diff(other) <= allowed;
            let contains = shorter >= 3 && (cl.contains(&n) || n.contains(&cl));
            let same_verb = verb.is_some() && cl.rsplit_once('.').map(|(_, v)| v) == verb;
            if !(near || contains || same_verb) {
                return None;
            }
            let d = osa_distance(&n, &cl);
            let class = if d <= allowed {
                0
            } else if contains {
                1
            } else if same_verb {
                2
            } else {
                return None;
            };
            Some((class, d, n.len().abs_diff(cl.len()), c))
        })
        .collect();
    scored.sort();
    scored.dedup_by(|a, b| a.3 == b.3);
    scored.into_iter().take(5).map(|s| s.3.to_string()).collect()
}

/// Optimal string alignment distance: Levenshtein plus adjacent transpositions. Three rows of
/// the shorter string's length are kept, whatever the length of the longer one.
fn osa_distance(a: &str, b: &str) -> usize {
    let mut a: Vec<char> = a.chars().collect();
    let mut b: Vec<char> = b.chars().collect();
    // The distance is the same either way round: the rows are as long as the shorter one.
    if b.len() > a.len() {
        std::mem::swap(&mut a, &mut b);
    }
    // The rows of i - 2, i - 1 and i.
    let (mut before, mut last, mut row) = (vec![0usize; b.len() + 1], (0..=b.len()).collect::<Vec<usize>>(), vec![0usize; b.len() + 1]);
    for i in 1..=a.len() {
        row[0] = i;
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut v = (last[j] + 1).min(row[j - 1] + 1).min(last[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                v = v.min(before[j - 2] + 1);
            }
            row[j] = v;
        }
        std::mem::swap(&mut before, &mut last);
        std::mem::swap(&mut last, &mut row);
    }
    last[b.len()]
}

#[cfg(test)]
mod tests {
    use super::{osa_distance, similar, type_fingerprint};
    use schemars::JsonSchema;
    use serde::Deserialize;

    /// What postcard does not write must not change the fingerprint (it would refuse every old
    /// save for nothing); what it does write must, including where only the trace sees it.
    #[test]
    fn fingerprint_ignores_what_postcard_does_not_write() {
        macro_rules! fp_eq {
            ($a:ty, $b:ty, $why:literal) => {
                assert_eq!(type_fingerprint::<$a>(), type_fingerprint::<$b>(), $why)
            };
        }
        macro_rules! fp_ne {
            ($a:ty, $b:ty, $why:literal) => {
                assert_ne!(type_fingerprint::<$a>(), type_fingerprint::<$b>(), $why)
            };
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        enum Plain {
            Off,
            Idle,
            On { a: f32 },
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        enum DocUnit {
            /// Switched off.
            Off,
            Idle,
            On {
                a: f32,
            },
        }
        fp_eq!(Plain, DocUnit, "a doc comment on a unit variant");
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        enum Units {
            A,
            B,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        enum DocUnits {
            /// The first.
            A,
            /// The second.
            B,
        }
        fp_eq!(Units, DocUnits, "doc comments on every unit variant");
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        enum Swapped {
            B,
            A,
        }
        fp_ne!(Units, Swapped, "unit variants reordered (the trace keeps the order)");

        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct F {
            a: f32,
            b: u8,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        #[serde(deny_unknown_fields)]
        struct FStrict {
            a: f32,
            #[serde(default)]
            b: u8,
        }
        #[derive(Deserialize, JsonSchema, Default)]
        #[allow(dead_code)]
        #[serde(default)]
        struct FDefault {
            a: f32,
            b: u8,
        }
        fp_eq!(F, FStrict, "default and deny_unknown_fields");
        fp_eq!(F, FDefault, "a struct-level default");
        #[derive(Deserialize, JsonSchema, Default)]
        #[allow(dead_code)]
        #[serde(default)]
        struct FSwapped {
            b: u8,
            a: f32,
        }
        fp_ne!(FDefault, FSwapped, "defaulted fields reordered");
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct FOpt {
            a: f32,
            b: Option<u8>,
        }
        fp_ne!(F, FOpt, "Option adds a tag");

        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct Meters(f32);
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        #[serde(transparent)]
        struct Kg(f32);
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct G {
            a: Meters,
            b: u8,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct H {
            a: Kg,
            b: u8,
        }
        fp_eq!(F, G, "a newtype wrapper");
        fp_eq!(F, H, "a transparent wrapper");

        // Sharing: one type used twice reads the same as two identical types (each use of a
        // definition writes its whole canonical form, not a back-reference).
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct Seconds(f32);
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct F2 {
            a: f32,
            b: f32,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct G2 {
            a: Meters,
            b: Meters,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct H2 {
            a: Meters,
            b: Seconds,
        }
        fp_eq!(F2, G2, "a newtype used twice");
        fp_eq!(G2, H2, "one newtype or two identical ones");
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct V2 {
            x: f32,
            y: f32,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct Vel {
            x: f32,
            y: f32,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct BodyA {
            pos: V2,
            vel: V2,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct BodyB {
            pos: V2,
            vel: Vel,
        }
        fp_eq!(BodyA, BodyB, "a type split into two identical ones");
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct Inner1 {
            x: f32,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct Inner2 {
            x: Meters,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct Outer1 {
            a: Inner1,
            b: V2,
            c: V2,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct Outer2 {
            a: Inner2,
            b: V2,
            c: V2,
        }
        fp_eq!(Outer1, Outer2, "an extra definition elsewhere");

        // Option of a newtype or of the type inside; sets and sequences.
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct O1 {
            a: Option<f32>,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct O2 {
            a: Option<Meters>,
        }
        fp_eq!(O1, O2, "Option of a newtype");
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct O3 {
            a: Option<Units>,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct O4 {
            a: Option<Swapped>,
        }
        fp_ne!(O3, O4, "Option of reordered unit variants");
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct SetOf {
            a: std::collections::BTreeSet<u32>,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct VecOf {
            a: Vec<u32>,
        }
        fp_eq!(SetOf, VecOf, "a set is a sequence");

        // Definition names that JSON pointers escape still resolve to their definition.
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        #[schemars(rename = "a/b~c")]
        struct Odd {
            a: f32,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        #[schemars(rename = "Plain2")]
        struct Odd2 {
            a: f32,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct UsesOdd {
            x: Odd,
            y: Odd,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct UsesOdd2 {
            x: Odd2,
            y: Odd2,
        }
        fp_eq!(UsesOdd, UsesOdd2, "an escaped definition name");

        // Mutually recursive definitions: names do not matter, which one is reached first does
        // not leak into the other's form.
        macro_rules! lang {
            ($expr:ident, $stmt:ident, $prog:ident) => {
                #[derive(Deserialize, JsonSchema)]
                #[allow(dead_code)]
                enum $expr {
                    Lit(f32),
                    Block(Vec<$stmt>),
                }
                #[derive(Deserialize, JsonSchema)]
                #[allow(dead_code)]
                enum $stmt {
                    Eval($expr),
                    Nop,
                }
                #[derive(Deserialize, JsonSchema)]
                #[allow(dead_code)]
                struct $prog {
                    e: $expr,
                    s: $stmt,
                    t: $stmt,
                }
            };
        }
        lang!(ExprA, StmtA, ProgA);
        lang!(ExprB, StmtB, ProgB);
        fp_eq!(ProgA, ProgB, "the same recursive types under other names");

        // A newtype inside a recursive cycle or around a recursive root (schemars writes the
        // root's self-reference as `"$ref": "#"`), and identical recursive types.
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct TreeA {
            name: String,
            kids: Vec<TreeA>,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct Kids(Vec<TreeB>);
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct TreeB {
            name: String,
            kids: Kids,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct SceneA {
            root: TreeA,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct SceneB {
            root: TreeB,
        }
        fp_eq!(SceneA, SceneB, "a newtype inside a recursive cycle");
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct Graph(TreeA);
        fp_eq!(TreeA, Graph, "a newtype around a recursive root");
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct XA {
            v: f32,
            zs: Vec<ZA>,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct ZA {
            w: u8,
            xs: Vec<XA>,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct XB {
            v: f32,
            zs: Vec<ZA>,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct S1 {
            a: XA,
            b: ZA,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct S2 {
            a: XB,
            b: ZA,
        }
        fp_eq!(S1, S2, "a recursive type and an identical copy of it");
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct OptOpt {
            a: Option<Option<f32>>,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct MaybeF(Option<f32>);
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct OptNew {
            a: Option<MaybeF>,
        }
        fp_eq!(OptOpt, OptNew, "a newtype around an inner Option");

        // One enum used twice or two identical ones; a generic enum given a newtype argument.
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        enum OnOff {
            Off,
            On(f32),
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        enum OnOff2 {
            Off,
            On(f32),
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct LampOne {
            power: OnOff,
            mode: OnOff,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct LampTwo {
            power: OnOff,
            mode: OnOff2,
        }
        fp_eq!(LampOne, LampTwo, "one enum used twice or two identical enums");
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        enum Track<T> {
            Const(T),
            Keys(Vec<(f32, T)>),
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct Radians(f32);
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct AnimPlain {
            rot: Track<f32>,
            scale: Track<f32>,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct AnimWrapped {
            rot: Track<Radians>,
            scale: Track<f32>,
        }
        fp_eq!(AnimPlain, AnimWrapped, "a generic enum given a newtype argument");
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        enum OnOffU8 {
            Off,
            On(u8),
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct LampMixed {
            power: OnOff,
            mode: OnOffU8,
        }
        fp_ne!(LampOne, LampMixed, "enums that only look alike stay apart");
    }

    /// A long chain of definitions is canonicalized without recursion (a small stack fits it),
    /// and a definition named `#` is a definition, not the root.
    #[test]
    fn deep_and_oddly_named_definitions() {
        use serde_json::{Map, json};
        let n = 1200;
        let mut defs = Map::new();
        for i in 0..n {
            let next =
                if i + 1 < n { json!({"$ref": format!("#/$defs/D{}", i + 1)}) } else { json!({"type": "integer", "format": "uint8"}) };
            defs.insert(format!("D{i}"), json!({"type": "object", "properties": {"x": next}}));
        }
        let chain = json!({"$ref": "#/$defs/D0", "$defs": defs});
        let canon = move || super::schema_fingerprint(&schemars::Schema::try_from(chain).expect("schema"));
        // A small thread natively; wasm has no threads (and a 4 MB stack).
        #[cfg(not(target_os = "emscripten"))]
        let _ = std::thread::Builder::new().stack_size(256 << 10).spawn(canon).expect("spawn").join().expect("no stack overflow");
        #[cfg(target_os = "emscripten")]
        let _ = canon();
        // `{x: <def named "#">, y}` against `{x: <the root>, y}`.
        let named = json!({"type": "object", "properties": {"x": {"$ref": "#/$defs/%23"}, "y": {"type": "integer"}},
            "$defs": {"#": {"type": "object", "properties": {"a": {"type": "integer"}}}}});
        let rooted = json!({"type": "object", "properties": {"x": {"$ref": "#"}, "y": {"type": "integer"}}});
        let fp = |v: serde_json::Value| super::schema_fingerprint(&schemars::Schema::try_from(v).expect("schema"));
        assert_ne!(fp(named), fp(rooted));
    }

    /// Inline content under an `Option` (`type: [.., "null"]` or `anyOf` with null) at every
    /// level reads as the same content without it, and is not copied level by level (which took
    /// seconds at a few thousand levels); a long newtype chain referenced many times resolves
    /// each reference once.
    #[test]
    fn inline_options_and_newtype_chains_stay_linear() {
        use serde_json::{Map, Value, json};
        fn nested(depth: usize, wrap: u8) -> Value {
            let mut v = json!({"type": "integer", "format": "uint8"});
            for i in 0..depth {
                let mut m = Map::new();
                match (wrap, i % 2) {
                    (0, _) => {
                        m.insert("type".into(), json!("array"));
                        m.insert("items".into(), v);
                    }
                    (_, 0) => {
                        m.insert("type".into(), json!(["array", "null"]));
                        m.insert("items".into(), v);
                    }
                    _ => {
                        let mut inner = Map::new();
                        inner.insert("type".into(), json!("array"));
                        inner.insert("items".into(), v);
                        m.insert("anyOf".into(), Value::Array(vec![Value::Object(inner), json!({"type": "null"})]));
                    }
                }
                v = Value::Object(m);
            }
            v
        }
        let fp = |v: Value| {
            let schema = schemars::Schema::try_from(v).expect("schema");
            let fp = super::schema_fingerprint(&schema);
            std::mem::forget(schema); // dropping a deep Value recurses
            fp
        };
        let check = move |depth: usize| {
            let t = std::time::Instant::now();
            let (plain, wrapped) = (fp(nested(depth, 0)), fp(nested(depth, 1)));
            assert_eq!(plain, wrapped, "an Option reads as its content");
            t.elapsed()
        };
        #[cfg(not(target_os = "emscripten"))]
        {
            let took =
                std::thread::Builder::new().stack_size(64 << 20).spawn(move || check(4000)).expect("spawn").join().expect("no overflow");
            assert!(took.as_secs_f64() < 1.0, "{took:?}");
        }
        #[cfg(target_os = "emscripten")]
        check(300);
        // 20000 newtypes in a chain, each referenced by a field of one big struct.
        let n = 20000;
        let mut defs = Map::new();
        let mut props = Map::new();
        for i in 0..n {
            let next = if i + 1 < n { json!({"$ref": format!("#/$defs/N{}", i + 1)}) } else { json!({"type": "integer"}) };
            defs.insert(format!("N{i}"), next);
            props.insert(format!("f{i}"), json!({"$ref": "#/$defs/N0"}));
        }
        let t = std::time::Instant::now();
        let big = fp(json!({"type": "object", "properties": props, "$defs": defs}));
        assert!(t.elapsed().as_secs_f64() < 1.0, "{:?}", t.elapsed());
        let mut direct = Map::new();
        for i in 0..n {
            direct.insert(format!("f{i}"), json!({"type": "integer"}));
        }
        assert_eq!(big, fp(json!({"type": "object", "properties": direct})), "a newtype reads as what it holds");
    }

    /// A family of densely mutually recursive types (a game-logic language) is canonicalized
    /// fast: inlining each definition at every use would take seconds and gigabytes.
    #[test]
    fn mutually_recursive_families_canonicalize_fast() {
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        enum LValue {
            Num(f32),
            Var(String),
            Neg(Box<LValue>),
            Add(Box<LValue>, Box<LValue>),
            Of(Box<LTarget>, String),
            If(Box<LCond>, Box<LValue>, Box<LValue>),
            Count(Box<LFilter>),
            Call(Box<LFunc>, Vec<LValue>),
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        enum LCond {
            True,
            Not(Box<LCond>),
            And(Vec<LCond>),
            Lt(LValue, LValue),
            Has(Box<LTarget>, Box<LFilter>),
            On(Box<LEvent>),
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        enum LTarget {
            SelfE,
            Nearest(Box<LFilter>),
            Owner(Box<LTarget>),
            Pick(Vec<LTarget>, Box<LCond>),
            FromEvent(Box<LEvent>),
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        enum LFilter {
            Any,
            Tag(String),
            Within(LValue),
            Where(Box<LCond>),
            Both(Box<LFilter>, Box<LFilter>),
            Near(Box<LTarget>),
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        enum LEvent {
            Tick,
            Hit(Box<LFilter>),
            Signal(String, Option<Box<LValue>>),
            After(Box<LValue>, Box<LEvent>),
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        enum LAction {
            Nop,
            Set(String, LValue),
            Move(LTarget, LValue),
            Spawn(String, Box<LTarget>),
            Seq(Vec<LAction>),
            When(LCond, Box<LBlock>),
            Emit(Box<LEvent>),
            Apply(Box<LEffect>, LTarget),
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct LBlock {
            guard: Option<LCond>,
            actions: Vec<LAction>,
            otherwise: Option<Box<LBlock>>,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        enum LEffect {
            Damage(LValue),
            Push(LValue, LValue),
            Buff { stat: String, amount: LValue, until: Option<LEvent> },
            Chain(Vec<LEffect>, Box<LFilter>),
            Script(Box<LBlock>),
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        enum LFunc {
            Builtin(String),
            Lambda(Vec<String>, Box<LValue>),
            Pick(Box<LCond>, Box<LFunc>, Box<LFunc>),
            Act(Box<LAction>),
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct LRule {
            on: LEvent,
            when: LCond,
            then: LBlock,
            effects: Vec<LEffect>,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct LogicComp {
            rules: Vec<LRule>,
        }
        let schema = schemars::SchemaGenerator::default().into_root_schema_for::<LogicComp>();
        let canon = super::canon_schema(schema.as_value());
        assert!(canon.len() < 8 * schema.as_value().to_string().len(), "canonical form grew to {} bytes", canon.len());
        assert!(super::layout_trace::<LogicComp>().complete);
        let _ = type_fingerprint::<LogicComp>();
    }

    /// Numeric bounds and doc comments do not change the binary layout, so they must not change
    /// the fingerprint (a range tweak would otherwise refuse every old save); a retyped field
    /// must, including inside later enum variants (the trace explores them; the schema checks
    /// them too, as a second guard).
    #[test]
    fn fingerprint_ignores_numeric_bounds_but_not_types() {
        use crate::Entity;
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct Plain {
            budget: u64,
            rounds: u32,
            name: String,
            scale: f32,
            dims: [u8; 3],
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct Bounded {
            /// Documented now.
            #[schemars(range(min = 1, max = 100_000_000))]
            budget: u64,
            #[schemars(range(min = 1, max = 64))]
            rounds: u32,
            name: String,
            #[schemars(range(min = 0.0, max = 10.0))]
            scale: f32,
            dims: [u8; 3],
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct Patterned {
            budget: u64,
            rounds: u32,
            #[schemars(length(min = 1, max = 32), regex(pattern = "^[a-z]+$"))]
            name: String,
            scale: f32,
            dims: [u8; 3],
        }
        let plain = type_fingerprint::<Plain>();
        assert_eq!(type_fingerprint::<Bounded>(), plain, "range attributes only validate");
        assert_ne!(type_fingerprint::<Patterned>(), plain, "length/regex are kept (documented)");

        // Other validation-only schema keywords: NonZero (`minimum: 1` or `not: {const: 0}`),
        // string formats, and `required` on an Option.
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct Counts {
            teeth: u16,
            offset: i32,
            mail: String,
            nick: Option<String>,
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct CountsChecked {
            teeth: std::num::NonZeroU16,
            offset: std::num::NonZeroI32,
            #[schemars(email)]
            mail: String,
            #[schemars(required)]
            nick: Option<String>,
        }
        assert_eq!(type_fingerprint::<CountsChecked>(), type_fingerprint::<Counts>(), "NonZero, email and required only validate");

        // Inside a later enum variant (traced since every variant is explored; schema too).
        macro_rules! second_variant {
            ($name:ident, $t:ty) => {
                #[derive(Deserialize, JsonSchema)]
                #[allow(dead_code)]
                enum $name {
                    A,
                    B($t),
                }
            };
        }
        second_variant!(WPlain, Plain);
        second_variant!(WBounded, Bounded);
        second_variant!(WString, String);
        second_variant!(WEntity, Entity);
        second_variant!(WU64, u64);
        second_variant!(WU32, u32);
        second_variant!(WI64, i64);
        second_variant!(WArr3, [u8; 3]);
        second_variant!(WArr4, [u8; 4]);
        second_variant!(WVec, Vec<u8>);
        let fp = |f: fn() -> u64| f();
        assert_eq!(fp(type_fingerprint::<WBounded>), fp(type_fingerprint::<WPlain>));
        let distinct = [
            ("String", fp(type_fingerprint::<WString>)),
            ("Entity (u64 in postcard, a patterned string in the schema)", fp(type_fingerprint::<WEntity>)),
            ("u64", fp(type_fingerprint::<WU64>)),
            ("u32", fp(type_fingerprint::<WU32>)),
            ("i64", fp(type_fingerprint::<WI64>)),
            ("[u8; 3]", fp(type_fingerprint::<WArr3>)),
            ("[u8; 4]", fp(type_fingerprint::<WArr4>)),
            ("Vec<u8>", fp(type_fingerprint::<WVec>)),
        ];
        for (i, (a, fa)) in distinct.iter().enumerate() {
            for (b, fb) in &distinct[i + 1..] {
                assert_ne!(fa, fb, "{a} and {b} in a later enum variant must not share a fingerprint");
            }
        }
    }

    #[test]
    fn similar_suggests_typos_not_unrelated_names() {
        let s = |n: &str, c: &[&str]| similar(n, c.iter().copied());
        assert_eq!(s("spcae", &["space", "shift", "escape"]), vec!["space"]);
        assert!(s("agentmod", &["test_mod"]).is_empty(), "{:?}", s("agentmod", &["test_mod"]));
        assert_eq!(s("Velocity", &["test.Velocity", "core.Name"]), vec!["test.Velocity"]);
        assert_eq!(s("entity.spwn", &["entity.spawn", "entity.get", "sim.step"])[0], "entity.spawn");
        assert_eq!(s("phys.step", &["sim.step", "physics.stats"]), vec!["sim.step"]);
        assert!(s("ab", &["xy", "cd"]).is_empty());
    }

    /// The distance kept in three rows is the one of the whole table, either way round, and a
    /// needle of a megabyte is answered from its length alone (the whole table of it against
    /// eleven names took a second and half a gigabyte).
    #[test]
    fn similar_takes_a_needle_of_any_length() {
        fn whole_table(a: &str, b: &str) -> usize {
            let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
            let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
            for (i, row) in d.iter_mut().enumerate() {
                row[0] = i;
            }
            for (j, cell) in d[0].iter_mut().enumerate() {
                *cell = j;
            }
            for i in 1..=a.len() {
                for j in 1..=b.len() {
                    let cost = usize::from(a[i - 1] != b[j - 1]);
                    let mut v = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
                    if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                        v = v.min(d[i - 2][j - 2] + 1);
                    }
                    d[i][j] = v;
                }
            }
            d[a.len()][b.len()]
        }
        let words = [
            "",
            "a",
            "ab",
            "ba",
            "spcae",
            "space",
            "entity.spwn",
            "entity.spawn",
            "impact_metal",
            "impact_metal_bright",
            "xyxyxy",
            "yxyxyx",
        ];
        for a in words {
            for b in words {
                assert_eq!((osa_distance(a, b), osa_distance(b, a)), (whole_table(a, b), whole_table(a, b)), "{a:?} {b:?}");
            }
        }
        let big = "x".repeat(1 << 20);
        let names = ["impact_metal", "impact_glass", "destroy_wood", "sim.step"];
        assert!(similar(&big, names.iter().copied()).is_empty());
        // One that it contains is still found, with three short rows.
        assert_eq!(similar(&big, ["xxx", "impact_metal"].iter().copied()), vec!["xxx"]);
        assert_eq!(osa_distance(&big, "xxx"), (1 << 20) - 3);
    }
}
