//! Deterministic math for scripts.
//!
//! Luau's `math.sin` & co. call the platform C libm (Apple libm natively, musl in wasm); they are
//! not bit-identical. We replace every transcendental `math.*` function with the pure-Rust `libm`
//! crate (a musl port: same bits on every target) and disable the matching compiler builtins so
//! Luau's FASTCALL path cannot bypass the replacement. The `^` operator calls C `pow` directly
//! from the VM, so this crate also defines the C symbol `pow` (see [`pow`]).
//!
//! Randomness (`math.random`, `gv.rng()`) comes from the serialized `core.Rng` (see bindings).
use gv_core::Rng;
use mlua::{Lua, Result as LuaResult, Table};

/// Builtins the Luau compiler must not fast-call or constant-fold (they would use host libm).
pub(crate) const DISABLED_BUILTINS: &[&str] = &[
    "math.sin",
    "math.cos",
    "math.tan",
    "math.asin",
    "math.acos",
    "math.atan",
    "math.atan2",
    "math.exp",
    "math.log",
    "math.log10",
    "math.pow",
    "math.sinh",
    "math.cosh",
    "math.tanh",
];

/// Deterministic C `pow` for the whole binary.
///
/// The Luau VM evaluates `a ^ b` (and its compile-time constant folding) with C `pow`, which is
/// the platform libm natively (Apple) and musl in wasm; they differ in the last bit for some
/// inputs. Defining the symbol here makes every statically linked caller (Luau, Rust `powf`)
/// use the `libm` crate instead, so `^` is bit-identical on every target. Dynamic libraries
/// (system frameworks) keep their own binding. Verified at VM start by [`FloatParity`].
#[unsafe(no_mangle)]
pub extern "C" fn pow(x: f64, y: f64) -> f64 {
    libm::pow(x, y)
}

fn f1(lua: &Lua, t: &Table, name: &str, f: fn(f64) -> f64) -> LuaResult<()> {
    t.raw_set(name, lua.create_function(move |_, x: f64| Ok(f(x)))?)
}

/// Replace transcendental functions of the (not yet sandboxed) `math` and `vector` libraries.
pub(crate) fn install(lua: &Lua, globals: &Table) -> LuaResult<()> {
    let math: Table = globals.raw_get("math")?;
    f1(lua, &math, "sin", libm::sin)?;
    f1(lua, &math, "cos", libm::cos)?;
    f1(lua, &math, "tan", libm::tan)?;
    f1(lua, &math, "asin", libm::asin)?;
    f1(lua, &math, "acos", libm::acos)?;
    f1(lua, &math, "exp", libm::exp)?;
    f1(lua, &math, "log10", libm::log10)?;
    f1(lua, &math, "sinh", libm::sinh)?;
    f1(lua, &math, "cosh", libm::cosh)?;
    f1(lua, &math, "tanh", libm::tanh)?;
    // math.atan(y [, x]): one argument like Luau, two like Lua 5.3 (= atan2).
    math.raw_set(
        "atan",
        lua.create_function(|_, (y, x): (f64, Option<f64>)| {
            Ok(match x {
                Some(x) => libm::atan2(y, x),
                None => libm::atan(y),
            })
        })?,
    )?;
    math.raw_set("atan2", lua.create_function(|_, (y, x): (f64, f64)| Ok(libm::atan2(y, x)))?)?;
    math.raw_set("pow", lua.create_function(|_, (x, y): (f64, f64)| Ok(libm::pow(x, y)))?)?;
    // math.log(x [, base]) with Luau's special cases for base 2 and 10.
    math.raw_set(
        "log",
        lua.create_function(|_, (x, base): (f64, Option<f64>)| {
            Ok(match base {
                None => libm::log(x),
                Some(b) if b == 2.0 => libm::log2(x),
                Some(b) if b == 10.0 => libm::log10(x),
                Some(b) => libm::log(x) / libm::log(b),
            })
        })?,
    )?;

    // vector.angle uses C atan2; replace it (f32 cross/dot like Luau, libm atan2).
    if let Ok(vector) = globals.raw_get::<Table>("vector") {
        vector.raw_set(
            "angle",
            lua.create_function(|_, (a, b, axis): (mlua::Vector, mlua::Vector, Option<mlua::Vector>)| {
                let (a, b) = ([a.x(), a.y(), a.z()], [b.x(), b.y(), b.z()]);
                let cross = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
                let sin_a = (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt() as f64;
                let cos_a = (a[0] * b[0] + a[1] * b[1] + a[2] * b[2]) as f64;
                let mut angle = libm::atan2(sin_a, cos_a);
                if let Some(ax) = axis
                    && cross[0] * ax.x() + cross[1] * ax.y() + cross[2] * ax.z() < 0.0
                {
                    angle = -angle;
                }
                Ok(angle)
            })?,
        )?;
    }
    Ok(())
}

/// Uniform float in [0, 1) with 53 random bits (two PCG32 draws).
pub(crate) fn rng_f64(rng: &mut Rng) -> f64 {
    let a = (rng.next_u32() >> 5) as f64; // 27 bits
    let b = (rng.next_u32() >> 6) as f64; // 26 bits
    (a * 67_108_864.0 + b) * (1.0 / 9_007_199_254_740_992.0)
}

/// Uniform integer in [lo, hi] (inclusive), Lua `math.random(m, n)` semantics.
pub(crate) fn rng_int(rng: &mut Rng, lo: i64, hi: i64) -> Result<i64, String> {
    if lo > hi {
        return Err(format!("interval is empty ({lo} > {hi})"));
    }
    let span = (hi as i128 - lo as i128 + 1) as u128;
    if span > 1u128 << 32 {
        return Err(format!("interval [{lo}, {hi}] is too large (at most 2^32 values)"));
    }
    let off = if span == 1u128 << 32 { rng.next_u32() as u64 } else { rng.below(span as u32) as u64 };
    Ok((lo as i128 + off as i128) as i64)
}

/// Lua number → i64 when it is integral (Lua's "number has no integer representation").
pub(crate) fn int_arg(v: f64, what: &str) -> LuaResult<i64> {
    if v.fract() != 0.0 || !v.is_finite() || v.abs() > 9.007_199_254_740_992e15 {
        return Err(mlua::Error::runtime(format!("{what}: number {v} has no integer representation")));
    }
    Ok(v as i64)
}

/// Result of the start-up self check that native and wasm builds compute script math identically.
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct FloatParity {
    /// True when the Luau VM was compiled with FP contraction (FMA): then `%`, `//`-adjacent
    /// expressions, `math.lerp` and vector ops differ from wasm. Fix: `LUAU_CXXFLAGS=-ffp-contract=off`.
    pub fma_contraction: bool,
    /// True when `x ^ y` inside Luau matches the `libm` crate bit for bit (the `pow` override is linked).
    pub pow_is_libm: bool,
}
impl FloatParity {
    pub fn ok(&self) -> bool {
        !self.fma_contraction && self.pow_is_libm
    }
}

/// Probe the VM: compare Luau `%` and `^` with exactly-rounded Rust equivalents.
pub(crate) fn probe(lua: &Lua) -> LuaResult<FloatParity> {
    let f: mlua::Function = lua
        .load(
            "return function(n) local m, p = 0, 0 for i = 1, n do local a = i * 0.731 m = m + a % 0.37 \
             p = p + (1 + i * 0.0137) ^ (1.37 + (i % 7) * 0.1) end return m, p end",
        )
        .set_name("=gv_script.float_probe")
        .eval()?;
    const N: u32 = 2000;
    let (m, p): (f64, f64) = f.call(N)?;
    let (mut em, mut ep) = (0.0f64, 0.0f64);
    for i in 1..=N {
        let a = i as f64 * 0.731;
        em += a - (a / 0.37).floor() * 0.37;
        ep += libm::pow(1.0 + i as f64 * 0.0137, 1.37 + (i % 7) as f64 * 0.1);
    }
    Ok(FloatParity { fma_contraction: m.to_bits() != em.to_bits(), pow_is_libm: p.to_bits() == ep.to_bits() })
}
