//! Binary-layout probe for snapshot schema fingerprints ([`crate::registry::type_fingerprint`]).
//!
//! Drives a type's `Deserialize` impl with a recording, non-self-describing deserializer and
//! returns the requests it makes (`struct{a,b}`, `f32`, `seq`, `@0`...): what a positional format
//! such as postcard depends on, including the field order that JSON schemas lose. Values are not
//! recorded, and neither are newtype wrappers (postcard writes none).
//!
//! **Enums.** A `Deserialize` impl goes down one variant per enum, so the probe runs it again and
//! again until every variant of every enum type has been read to its end. Each enum *type* is
//! traced once wherever it appears, listed after the main stream with the contents of its
//! variants, and streams refer to it by its label `@n`:
//!
//! ```text
//! struct{shape,x};@0;f32;|@0=enum{Ball,Box}#0:f32;#1:tuple2;f32;f32;
//! ```
//!
//! Types are told apart by their `Deserialize` visitor's `TypeId` (generic arguments included),
//! name and variant list, which only steers the probe. The trace holds no Rust type names and does
//! not depend on the order in which the runs found things. Types whose listings read the same all
//! the way down are one type: an enum used in two places, two identical enums, and `Track<f32>`
//! beside `Track<Meters>` (see [`classes`]). Labels are numbered as first referred to (the main
//! stream, then each listed type, breadth first), and each stream's records are sorted.
//!
//! At each enum a run picks a variant in this order:
//! 1. one not explored yet (several at once where a type occurs more than once);
//! 2. a finished one on the shortest way to an enum with variants left;
//! 3. the finished variants in turn, by the value set of the stream reading the enum, fewest
//!    nested enums first. Here a "finished" variant is one that read to its end.
//!
//! The main stream also remembers each of its enum reads (a *site*: the `n`-th read under a
//! value set, of type `@k`) and the variants the reads before it took the first time a run got
//! there (its route). Once the main stream was read under every value set, runs take every
//! usable variant at every site, under the site's value set: a run follows the route to the
//! first site with variants left, takes one there, and takes an untaken one at the sites after
//! it within a window (per value set: halved by refusals, doubled by runs that get through).
//! So a hand-written impl that reads a tag enum and then a layout per variant (a version tag)
//! shows every path, even when the tag type was read before, and derived types (whose layout
//! does not depend on the variants) take a few runs per variant, not one per read. A run the
//! main stream is refused after is narrowed down by halves to one of the untaken variants read
//! before the error: the next run takes untaken variants only at the first half of their
//! sites, and when it gets through, the rest are narrowed down (until a window is known, the
//! variant headed for is tried alone first). The one left is then forced at its site while the
//! reads around it turn, one turn per run, since a check may need particular variants before
//! or after it (a combination): the reads before it on the route, and those after it before
//! the refusal. First as the route goes, then all taking the same variant of their rotation
//! (the taken variants, then the others; a read that is no site, which no run that got through
//! made, its type's finished variants once none is left to explore), then by strides: the
//! `n`-th read takes the `a + b·n`-th, for every start `a` and stride `b` while rotations are
//! at most [`FULL_TURNS`] long (every pair of variants at two reads in a row), else for one
//! start per stride. When turning the reads before the site leads elsewhere (a tag they hold
//! leads to it), only the reads after it turn from then on, from the first turn they have not
//! had. A turn refused before the site (a check on the reads before it) is a refused turn, and
//! runs again with the reads before the site on the route once the others are used up (the
//! reads after it did not get that turn); then so do the turns refused at or after the site
//! with the reads before it turned (a check after the site on those reads), all unless a run on
//! the route was refused at the site, before any read after it. Refused at every turn, it is
//! not taken there (a validator, or a tag value the impl does not support), and from then on
//! that variant of its type gets one turn at other sites (under that value set). When those
//! runs closed a recursion after the site, a container that closed there is learned first (see
//! **Recursion**), each value set's first read is taken again (so every path is read with it)
//! and the turns start again, sized again by the first run that gets further than the one that
//! sized them; when they closed one only before it (a tag that needs a tree read earlier to
//! hold elements), the last of those goes on trial there (once per variant and value set: not
//! after the variant failed at another site) and the turns start again the same way (not those
//! refused at or after the site again): it is kept once a run gets through there (or learned
//! for good after it), and the other streams refused in runs where it closed are then read
//! again; it is dropped, with what was read while it was tried, when they are used up again or
//! the route no longer leads there (also when a run reaches the site's read with other
//! containers open: learning it moved the reads, and an enum read inside the tree took the
//! site's place). A container that closed after the site only in runs under the trial is
//! learned with it, kept or dropped with it. The variant is then failed there as above, by the
//! turns it had before the trial. A site
//! that runs heading for it do not reach (or where they change and narrow down nothing) twice
//! is given up, and a site given up with variants left, or left when a budget ends the trace,
//! marks it `|<truncated>`.
//!
//! Explored variants nest [`MAX_NESTED`] deep before finished ones are taken. A type with no
//! finished variant yet is still explored deeper: without limit while it is not already being
//! read, and up to [`MAX_DIVE`] when it is (a recursive dive). After that, one variant is read
//! with every option `None` and every sequence empty ([`BARE`]), which is the only way to finish
//! a type whose every variant recurses through an option or a sequence. If even that fails, the
//! run stops, and the stop counts against the innermost explored variant.
//!
//! A variant that never finished ends with `!`, and so does a main stream that never finished.
//! A variant never finishes when it stopped [`MAX_FAILS`] times at the shallowest depth its type
//! was met, or was rejected under every value set. A variant index the impl rejects (more names
//! than variants: `#[serde(alias)]`) reads `absent`.
//!
//! Every distinct record of a stream is kept, both from the runs that explored it and from the
//! runs that replayed it. A hand-written impl that reads differently by a tag or flag it read
//! (a version enum, a presence flag) therefore shows each path it took, joined with `~`.
//!
//! **Values.** Every stream (the main one and each variant's content) is read under each of four
//! value sets:
//! - ones: `1`, `1.0`, `"a"`, one element per sequence or map;
//! - varied: `1..=3`, rising fractions, three elements;
//! - zeros: `0`, `0.0`, `""`, one element;
//! - large: `48`, `4800` or `48000` by integer width, `45..=61`, four elements.
//!
//! Values come from the stream's own set and position, so a finished variant replays the values
//! it was read with. A set the impl rejects (validators, `NonZero`, a polygon that needs three
//! points) is skipped for that stream only. A stream that chose variants is first retried, as
//! [`RETRIES`] lists, because a validator may refuse only some variants: with the variants of
//! the first run that read it to its end, then with the lowest finished variants, each read of
//! a type one further than the one before (a check may need them apart), all alike (or equal),
//! or each read one further whatever its type (a variant and a tag that must not match); from
//! the third of those on, a type with a variant not explored yet, or explored and refused
//! under the value set it was explored with (a band whose bounds `ones` refuses), explores it
//! instead. A finished
//! variant replayed takes, below it, the variants of its first run that read it to its end,
//! where they sit lower than it (so the replay ends). Runs heading for sites only read the main
//! stream under value sets it accepts (a run with every option `None` makes no sites), so a
//! variant refused there does not reject a value set.
//! A stream rejected under every set never finishes, and a stream that read
//! no values and chose no variants is read once. Sequence and map elements are all read. A
//! sequence whose elements all read the same keeps one element record, and one with differing
//! elements keeps all of them in order (a header element followed by items). A tuple of
//! `u32::MAX` or more elements (`usize::MAX`: as many as the impl reads, a length postcard does
//! not write) is recorded as `tuple*` and handed out like a sequence.
//!
//! **Recursion** through an enum is closed by the variants being read. Through a sequence, map,
//! open-ended tuple or option it is closed by the visitor's type and the container's kind within
//! one stream (an option whose `visit_some` reads a sequence with the same visitor is not
//! recursion). The closing occurrence is read empty (`None`) and recorded as `^k`: the same
//! container as the one open `k` levels up (of the sequences, maps and options open in the
//! stream), read from there on. So two recursions that read alike until they close, but go
//! back to different places, trace differently. A container closes at its second occurrence
//! inside itself. When a stream is refused under every value set after sequences or maps closed
//! there (a non-empty check, made right away or once later fields were read), or under some
//! in runs that closed one while it got through under the others (a path only some value sets
//! lead to, a version), the containers that closed in its refused runs are tried one at a time,
//! the last closed first, and then all together (two checks): on trial, a container is learned
//! and the stream is read again under the value sets it was refused under; it is kept once the
//! stream finishes under one of them, and dropped for the next when the stream is refused there
//! again (a stream refused under every value set learns them together for good). What other
//! streams read while a container was on trial and opened where it would have closed (their
//! records, the main stream's sites) is held until it is decided: kept with it, or forgotten
//! with it together with the value sets only it gave (read again then, and the sites the runs
//! held so headed for are steered again), so a container tried and dropped leaves no trace.
//! Containers still on trial when nothing is left to decide them are kept. A main-stream
//! variant refused at every turn at a site in runs that closed a recursion after it (a path
//! only that tag variant leads to) learns the last container that closed after the site for
//! good (also one another stream is only trying then), and its turns start again (see above
//! for one that closed before the site). A learned container opens again, once, when a way out
//! opened since its first occurrence (an option, or a sequence or map that may be empty); below
//! that, a way out met for the first time and not learned is read empty at once (`^0`), so the
//! recursion ends there. The values after a container opened again go on from those it holds
//! (a check may compare them: every clip starts before the timeline ends). An option read
//! `None` so is learned like a container when the stream is refused (a menu item that needs an
//! action or a submenu). When a container is learned or dropped, the other streams refused in
//! runs where it closed are read again under the value sets those runs refused.
//!
//! **Errors.** An error that the impl swallows (`unwrap_or_default`, `DefaultOnError`) leaves the
//! stream it was swallowed in unfinished for that value set: a positional format cannot skip a
//! value that failed to read. `deserialize_any`, `deserialize_identifier` and
//! `deserialize_ignored_any`, which postcard refuses (`#[serde(tag)]`, `untagged`, `flatten`),
//! stop the stream.
//!
//! **Budgets.** These cut the trace:
//! - nesting deeper than [`MAX_DEPTH`] levels;
//! - a run reading more than [`MAX_NODES`] nodes (that value set is skipped for the stream
//!   explored innermost);
//! - the run and node budgets of the whole trace.
//!
//! A run that changes nothing first retries the variants given up on (once per growth of what is
//! finished), then runs without detours to enums with variants left, then ends the trace (a run
//! heading for a main-stream read counts against that read instead). A
//! trace that was cut, or ended with work left, ends with `|<truncated>`. [`report`] says whether
//! the trace is complete, and the engine's tests require that of every registered component and
//! resource.
//!
//! The stack holds about six copies of each enum value per enum level the probe dives (in the
//! dev and test builds), and it dives at most [`MAX_DEPTH`] levels. A recursive type holding a
//! big inline array can need that much: about 3 MB for 16 KB at each level, more than a test
//! thread has. Box big arrays inside recursive types.
//!
//! **Not covered.** What a fingerprint does *not* catch, or gets wrong:
//! - Combinations: each variant is read to its end somewhere, not beside every combination of
//!   the variants around it. A read in the main stream takes every usable variant, but a read
//!   inside a variant's content rotates through up to four, one per value set (and the variants
//!   replays take). So a hand-written impl inside a variant's content whose layout depends on
//!   the variant it read (a version tag with more than four variants, or one only some value
//!   sets accept) can show only some of its paths while the trace reads complete; at a
//!   component's top level (the main stream) it shows them all. An impl whose layout depends
//!   on one particular combination can go unseen, and so can a layout that no value set
//!   reaches. Sites are told apart by their place in the read order, so a read that
//!   only some earlier variants lead to can count as another read in that place.
//! - A variant that a check accepts only with particular reads around it (a straight pipe joins
//!   opposite sides) is found in the main stream by its turns. Those cover every pair of
//!   variants only at two reads in a row whose rotations are short, and no longer turn the reads
//!   before the site once that leads elsewhere (a tag before the reads the check needs). In
//!   other streams only the retries look, and a variant they miss is not seen: the trace reads
//!   complete without its path (as for a variant the impl never accepts there). At a second
//!   site (any main-stream read of that enum type, also in an unrelated record), one turn (see
//!   above) can miss them too: that variant is then not taken there.
//! - Cost: a check over a whole grid of enums (exactly one spawn, all different) takes several
//!   runs per cell and value set, thousands for a 16x16 grid. A variant refused at every turn
//!   costs about a run per turn and value set: 17 turns for rotations of four variants, twice
//!   the widest rotation for longer ones, counted again from the reads after the site when
//!   turning those before it loses the way, and again after a container is learned or tried
//!   there; turns refused for the reads before the site run once more at the end, and runs
//!   that lost the way or explored something new come on top. Each container a stream tries
//!   costs a few runs per value set it was refused under.
//! - `~` alternatives do not say which value set, or which variant of an enum read before them,
//!   produced each: a hand-written impl whose branches for two variants of a tag are swapped
//!   traces the same.
//! - Which combinations of tag paths the main stream shows depends on the order the runs went
//!   in, which follows the Rust types: an impl whose main-stream path depends on more than one
//!   tag read can trace differently when one tag type is swapped for an identical copy (a false
//!   alarm, not a missed change).
//! - Options are read `Some` (except where they close a recursion), so an impl that requires
//!   one of two options to be `None` is rejected under every value set and never finishes
//!   (`!`).
//! - Recursive types that postcard writes alike can still trace differently, a false alarm
//!   rather than a missed change: `Vec<T>` inside `T` unrolls once, while the same tree split
//!   into two types that hold each other unrolls twice.
//! - A validator that makes a trace incomplete changes the fingerprint, and so does a non-empty
//!   check on a recursive sequence or map (it opens again past the ways out). A stream refused
//!   for another reason under some value sets in runs that closed a recursion tries the
//!   containers that closed and drops them again (more runs, the same trace); one refused under
//!   every value set learns them, and so does a site variant refused for another reason in
//!   runs that closed a recursion after the site (a container learned for good unrolls one
//!   level further everywhere: a false alarm at worst, which can leave the trace incomplete
//!   when the reads after it move); one with two recursive containers whose check is on the
//!   first learns the last as well, which can unroll it further (a false alarm). A container
//!   tried at a site whose opening moves the reads before it (the tree before the tag holds
//!   enums) is dropped: a variant that needs it is not taken there. A check among the values
//!   around a recursive container that has nothing to do with it (`min <= max` around a tree)
//!   sees other values once the container opens again (the values it holds come between): a
//!   value set it then refuses can unroll the container or be dropped, so the type can trace
//!   differently from the same check with no tree in between (a false alarm).
//! - An enum that the main stream reads only on a path the value set it is replayed with does
//!   not lead to (`varied` where it is accepted; a version only `ones` reads) can get only the
//!   variant explored first: the trace is then incomplete (`|<truncated>`), so registering the
//!   type fails rather than missing a change.
//! - A recursion whose only way out is an option that must be `Some` or a sequence that must
//!   hold an element never ends (no finite value does).
//! - A `DeserializeSeed` whose layout depends on state outside its type.
//! - Integer-coded enums (`serde_repr`) are traced as their integer, so give them explicit
//!   discriminants.
//!
//! A `Deserialize` impl must not panic on any input (snapshots are untrusted). A panic ends the
//! trace with `<panicked>` where panics unwind, and aborts in `panic = "abort"` builds
//! (`web-size`).
use serde::de::{
    self, DeserializeOwned, DeserializeSeed, Deserializer, EnumAccess, IntoDeserializer, MapAccess, SeqAccess, VariantAccess, Visitor,
};
use std::any::TypeId;
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::fmt::{self, Write as _};

/// Nesting levels (struct, tuple, sequence, map, option, newtype, enum) one value may span: a
/// safety net for the stack, cut with `|<truncated>`.
pub(crate) const MAX_DEPTH: usize = 32;
/// Explored variant contents nested in one another before types with a finished variant replay
/// one (a type with none is explored deeper, see [`MAX_DIVE`]).
pub(crate) const MAX_NESTED: usize = 4;
/// Explored variant contents nested in one another before a type with no finished variant,
/// already being read (a recursive dive), is read [`BARE`] instead, or the run stops.
const MAX_DIVE: usize = 2 * MAX_NESTED;
/// Detours to enums with variants left start at most this many levels below the shallowest depth
/// their type was met at.
const LEADS_SLACK: usize = 8;
/// Nodes one run may read; past that the run's value set is skipped for the stream explored
/// innermost, and the trace is marked `|<truncated>`.
const MAX_NODES: usize = 1 << 18;
/// Runs and nodes over all runs of one trace (a second or two natively when used up, longer in
/// wasm; the types the engine registers take milliseconds).
const MAX_RUNS: usize = 1 << 16;
const MAX_TOTAL_NODES: usize = 1 << 25;
/// Stops after which a variant is retried only shallower than it stopped.
pub(crate) const MAX_FAILS: u32 = 2;
/// Tuple lengths from here on are open-ended (see [`Probe::tuple`]).
const OPEN_TUPLE: usize = u32::MAX as usize;
/// Value sets: ones, varied, zeros, large.
const PROFILES: u8 = 4;
const ALL: u8 = (1 << PROFILES) - 1;
/// Replay-only value set: ones, with every option `None` and every sequence and map empty. A
/// variant that ends under it can be replayed to get past its type (see [`Explorer::choose`]);
/// what it reads is not recorded.
const BARE: u8 = PROFILES;
/// How a stream refused under a value set after it chose variants is read again, retry after
/// retry, before the set counts as rejected (a validator may refuse only some variants): each
/// read of an enum takes the `k`-th lowest finished variant of its type, `k` being, for the
/// read the `n`-th of its type and the `m`-th of the stream:
#[derive(Clone, Copy)]
enum Retry {
    /// `n + o`: the reads of a type apart (a check may need them to differ).
    Apart(usize),
    /// `o`: the reads of a type alike (or need them equal).
    Same(usize),
    /// `m + o`: reads of different types apart too (a variant and a tag that must not match).
    Along(usize),
}
/// The retries, in order (after the variants of the first run that read the stream to its end,
/// when there was one). From the third on, a type with variants not explored yet, or explored
/// and not finished, explores one instead.
const RETRIES: [Retry; 6] = [Retry::Apart(0), Retry::Apart(1), Retry::Same(0), Retry::Along(0), Retry::Apart(2), Retry::Same(1)];
/// Rotations up to this long turn through every pair of variants at two reads in a row when a
/// forced variant turns the reads around it (see [`Explorer::turns`]).
const FULL_TURNS: u32 = 4;

/// A layout trace and whether it is complete: every variant of every enum read to its end under
/// every value set it accepts, the main stream too, nothing cut, no panic.
pub(crate) struct Report {
    pub text: String,
    pub complete: bool,
    /// Runs it took (for tests of the probe's cost).
    #[cfg_attr(not(test), allow(dead_code))]
    pub runs: usize,
}

/// The layout trace of `T` (deterministic, identical on every platform).
pub(crate) fn trace<T: DeserializeOwned>() -> String {
    report::<T>().text
}

/// [`trace`] with its completeness.
pub(crate) fn report<T: DeserializeOwned>() -> Report {
    trace_within::<T>(MAX_RUNS, MAX_TOTAL_NODES)
}

fn trace_within<T: DeserializeOwned>(max_runs: usize, max_total_nodes: usize) -> Report {
    let mut ex = Explorer { max_total_nodes, window: [u32::MAX; PROFILES as usize], ..Explorer::default() };
    let mut panicked = false;
    let mut stalls = 0;
    let mut runs = 0;
    for _ in 0..max_runs {
        runs += 1;
        let before = (ex.generation, ex.shape);
        // The main stream is read under each value set first; then runs head for the sites
        // with variants left, each under the value set it was found with.
        let explore = ex.main.next_profile();
        ex.steer = match explore {
            Some(_) => None,
            None => ex.next.take().or_else(|| ex.next_site().map(|site| Steer::to(site, ex.window(site.0)))),
        };
        let profile = match ex.steer {
            Some(s) => s.site.0,
            None => explore.unwrap_or_else(|| ex.main.replay_profile()),
        };
        let mut p = Probe::new(&mut ex, profile);
        // Safety net only: a Deserialize impl that panics on probe values must not take the engine down.
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| T::deserialize(&mut p).is_ok()));
        let root_ok = match (p.root, &r) {
            (Some(ok), _) => ok,
            (None, Ok(ok)) => *ok && p.errs == 0,
            (None, Err(_)) => false,
        };
        let (nodes, cut, over, charged, origin) = (p.nodes, p.cut, p.over, p.charged, p.origin);
        let closed_at = std::mem::take(&mut p.closed_at);
        let main = p.ctx.swap_remove(0);
        ex.total += nodes;
        ex.cut |= cut;
        ex.over |= over;
        if r.is_err() {
            panicked = true;
            ex.main.keep(main.buf);
            break;
        }
        let outcome = if root_ok {
            if main.tainted { Outcome::Rejected } else { Outcome::Ok }
        } else if charged {
            Outcome::Failed
        } else {
            match origin {
                None => Outcome::Rejected,
                Some(o) if o.kind == Kind::Budget || (o.kind == Kind::Value && o.ctx == 0) => Outcome::Rejected,
                Some(_) => Outcome::Failed,
            }
        };
        let refused = outcome == Outcome::Rejected && origin.is_some_and(|o| o.kind == Kind::Value);
        let labels: Vec<usize> = match ex.steer {
            Some(_) => main.picks.iter().map(|(l, _)| *l).collect(),
            None => Vec::new(),
        };
        ex.finish_main(main, profile, outcome, refused);
        let steered = ex.steer.take();
        if let Some(steer) = steered {
            ex.steered(steer, outcome, origin.map(|o| o.pick), before, &labels, &closed_at);
        }
        let mut done = ex.main.complete() && !ex.work_left() && ex.next.is_none() && ex.next_site().is_none();
        if done && !ex.trials.is_empty() {
            // Nothing left that would decide them: kept, with what was held (it may lead on).
            ex.keep_trials();
            done = ex.main.complete() && !ex.work_left() && ex.next_site().is_none();
        }
        if done || ex.total >= ex.max_total_nodes {
            break;
        }
        // A run that changed nothing would repeat forever. Before giving up, retry the variants
        // given up on (once per growth of what is usable), then a run without detours. A run
        // that headed for a site counted against the site instead (it is given up on soon).
        if ex.generation != before.0 || steered.is_some() {
            (stalls, ex.no_leads) = (0, false);
        } else {
            stalls += 1;
            let revived = stalls == 1 && ex.revive();
            if !revived {
                if ex.no_leads {
                    break;
                }
                ex.no_leads = true;
            }
        }
    }
    ex.keep_trials();
    Report { runs, ..render(&ex, panicked) }
}

/// The trace text: the main stream, then each enum type with its variants' records. Types whose
/// listings read the same all the way down are one type (see [`classes`]); types are numbered
/// in canonical order and each stream's records are sorted, so the text depends neither on the
/// order in which the runs found things nor on which Rust types they were.
fn render(ex: &Explorer, panicked: bool) -> Report {
    let class = classes(ex);
    let (num, reps) = canonical(ex, &class);
    let map: Vec<usize> = class.iter().map(|c| num[*c]).collect();
    let mut out = String::new();
    let mut ok = put(&mut out, &ex.main, &map);
    for (c, &l) in reps.iter().enumerate() {
        let t = &ex.types[l];
        let _ = write!(out, "|@{c}={}", t.key);
        for (v, x) in t.vars.iter().enumerate().filter(|(_, x)| x.tried) {
            let _ = write!(out, "#{v}:");
            ok &= put(&mut out, x, &map);
        }
    }
    // Sites with variants left (the loop ended on a budget, or gave them up) are work left.
    let sites_left = ex.sites.iter().any(|(k, site)| ex.left(k.2, site));
    let truncated = ex.work_left() || sites_left || ex.over || (ex.cut && !ok);
    if truncated {
        out.push_str("|<truncated>");
    }
    if panicked {
        out.push_str("<panicked>");
    }
    Report { text: out, complete: ok && !truncated && !panicked, runs: 0 }
}

/// The records a stream shows: its distinct finished records, else the longest unfinished one.
fn shown(x: &Var) -> Vec<&str> {
    if x.records.is_empty() { vec![x.partial.as_str()] } else { x.records.iter().map(String::as_str).collect() }
}

/// A stream's shown records with their labels mapped through `map`, sorted.
fn relabeled(x: &Var, map: &[usize]) -> Vec<String> {
    let mut v: Vec<String> = shown(x)
        .into_iter()
        .map(|s| {
            let mut o = String::new();
            remap(&mut o, s, map);
            o
        })
        .collect();
    v.sort();
    v.dedup();
    v
}

/// Writes a stream (alternatives separated by `~`, `!` when unfinished); `true` when finished.
fn put(out: &mut String, x: &Var, map: &[usize]) -> bool {
    out.push_str(&relabeled(x, map).join("~"));
    if x.complete() {
        true
    } else {
        out.push('!');
        false
    }
}

/// What type `label` lists (its key, then each tried variant's records with labels read as
/// `class` and whether it finished).
fn listing(ex: &Explorer, label: usize, class: &[usize]) -> String {
    let t = &ex.types[label];
    let mut s = t.key.clone();
    for (v, x) in t.vars.iter().enumerate().filter(|(_, x)| x.tried) {
        let _ = write!(s, "#{v}:");
        s.push_str(&relabeled(x, class).join("~"));
        if !x.complete() {
            s.push('!');
        }
    }
    s
}

/// Classes of enum types by partition refinement (as when minimizing an automaton): types whose
/// listings read the same, with labels read as classes, are one class, until nothing splits.
/// One enum used twice and two identical enums (or `Track<f32>` and `Track<Meters>`) are then
/// one type. A class is numbered by the rank of what it lists, not by when it was found.
fn classes(ex: &Explorer) -> Vec<usize> {
    let n = ex.types.len();
    let mut class = vec![0usize; n];
    let mut count = usize::from(n > 0);
    loop {
        let sigs: Vec<(usize, String)> = (0..n).map(|l| (class[l], listing(ex, l, &class))).collect();
        let mut distinct: Vec<&(usize, String)> = sigs.iter().collect();
        distinct.sort();
        distinct.dedup();
        let next: Vec<usize> = sigs.iter().map(|s| distinct.binary_search(&s).unwrap_or(0)).collect();
        let stable = distinct.len() == count;
        (class, count) = (next, distinct.len());
        if stable {
            return class;
        }
    }
}

/// Canonical number of each class (in order of first reference in the main stream's sorted
/// records, then in the records of the classes listed so far, breadth first; classes no shown
/// stream refers to follow by rank) and a type standing for each, in that order.
fn canonical(ex: &Explorer, class: &[usize]) -> (Vec<usize>, Vec<usize>) {
    let k = class.iter().max().map_or(0, |m| m + 1);
    let mut rep = vec![usize::MAX; k];
    for (l, &c) in class.iter().enumerate() {
        if rep[c] == usize::MAX {
            rep[c] = l;
        }
    }
    let mut num = vec![usize::MAX; k];
    let mut order: Vec<usize> = Vec::new();
    let visit = |x: &Var, num: &mut Vec<usize>, order: &mut Vec<usize>| {
        for s in relabeled(x, class) {
            for c in refs(&s) {
                if num.get(c) == Some(&usize::MAX) {
                    num[c] = order.len();
                    order.push(c);
                }
            }
        }
    };
    visit(&ex.main, &mut num, &mut order);
    let mut i = 0;
    loop {
        while let Some(&c) = order.get(i) {
            for x in ex.types[rep[c]].vars.iter().filter(|x| x.tried) {
                visit(x, &mut num, &mut order);
            }
            i += 1;
        }
        match (0..k).find(|c| num[*c] == usize::MAX) {
            Some(c) => {
                num[c] = order.len();
                order.push(c);
            }
            None => break,
        }
    }
    (num, order.iter().map(|c| rep[*c]).collect())
}

/// Labels referenced in a record (`@n`; names are escaped, so `@` marks nothing else).
fn refs(s: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let mut it = s.chars().peekable();
    while let Some(ch) = it.next() {
        match ch {
            '\\' => {
                it.next();
            }
            '@' => {
                let mut l = 0usize;
                while let Some(d) = it.peek().and_then(|c| c.to_digit(10)) {
                    l = l.saturating_mul(10).saturating_add(d as usize);
                    it.next();
                }
                out.push(l);
            }
            _ => {}
        }
    }
    out
}

fn remap(out: &mut String, s: &str, map: &[usize]) {
    let mut it = s.chars().peekable();
    while let Some(ch) = it.next() {
        out.push(ch);
        match ch {
            '\\' => {
                if let Some(c) = it.next() {
                    out.push(c);
                }
            }
            '@' => {
                let mut l = 0usize;
                while let Some(d) = it.peek().and_then(|c| c.to_digit(10)) {
                    l = l.saturating_mul(10).saturating_add(d as usize);
                    it.next();
                }
                let _ = write!(out, "{}", map.get(l).copied().unwrap_or(l));
            }
            _ => {}
        }
    }
}

/// Appends `name` with the trace's separators escaped.
fn esc(out: &mut String, name: &str) {
    for ch in name.chars() {
        if "\\;,{}@|#:!^~".contains(ch) {
            out.push('\\');
        }
        out.push(ch);
    }
}

/// Identity of an enum type: its visitor's type, name and variants. Steers the probe; never traced.
type EnumId = (TypeId, &'static str, &'static [&'static str]);

/// An enum's name, variants and label.
type Named = (&'static str, &'static [&'static str], usize);

/// Whether two `'static` names (or name lists) are the same: by address first (the same call
/// site passes the same data), by content otherwise, so the answer does not depend on whether
/// the linker merged identical data.
fn same<T: ?Sized + PartialEq>(a: &'static T, b: &'static T) -> bool {
    std::ptr::eq(a, b) || a == b
}

/// What the runs so far learned about each enum type and the main stream.
#[derive(Default)]
struct Explorer {
    /// Enum types in the order they were found (their internal label is the index).
    types: Vec<Ty>,
    /// Labels by visitor type: (name, variants, label) for each enum read by it.
    labels: BTreeMap<TypeId, Vec<Named>>,
    main: Var,
    /// Some run was cut by the depth or a node budget.
    cut: bool,
    /// Some run overran [`MAX_NODES`]: a value set was skipped for that, not for the impl.
    over: bool,
    total: usize,
    max_total_nodes: usize,
    /// Bumped by every change of what the runs learned: a run that changed nothing would repeat
    /// forever.
    generation: u64,
    /// Bumped when a variant's usability, openness or enums below change, or a type is found:
    /// the caches below hold the value they were computed for.
    shape: u64,
    heights: (u64, Vec<Heights>),
    dists: (u64, Vec<Option<u32>>),
    /// Usable variants over all types; stops counted against a variant expire when it grows
    /// (what was missing below it may be there now). It only grows, so retries end.
    usable: usize,
    /// Variants retried only shallower than they stopped, revived when `usable` grows (and once
    /// more when the runs stall, see [`Explorer::revive`]).
    dead: Vec<(usize, u32)>,
    revived_at: Option<usize>,
    /// The next run takes no detours (after a run that changed nothing).
    no_leads: bool,
    /// The main stream's enum reads (see [`Site`]); the picks of the runs that found them
    /// (their routes); where [`Explorer::next_site`] starts looking, and the `usable` it was
    /// valid for (every site before it had nothing left).
    sites: BTreeMap<SiteKey, Site>,
    routes: Vec<Vec<(usize, u32)>>,
    cursor: (SiteKey, usize),
    /// The site this run heads for, and the variants it took at sites that had not taken them;
    /// the run planned for next (narrowing down a refusal, see [`Explorer::steered`]).
    steer: Option<Steer>,
    untaken: Vec<(SiteKey, u32)>,
    next: Option<Steer>,
    /// Per value set: how many reads after the site a run heading there takes untaken variants
    /// at (halved by refusals, doubled by runs that get through).
    window: [u32; PROFILES as usize],
    /// Variants (by value set and type) refused at every turn at some site: forced at another,
    /// they get one turn.
    failing: BTreeSet<(u8, usize, u32)>,
    /// The untaken picks of a refused run not cleared yet, where it was refused and the enums
    /// it read: when the run taking the first half of its picks gets through, the rest are
    /// narrowed down next.
    suspects: (Vec<(SiteKey, u32)>, Option<u32>, Vec<usize>),
    /// Sequences and maps (by visitor type and kind) the impl seems to refuse to read empty
    /// where they closed a recursion, and options it seems to refuse `None` where they closed
    /// below one (see [`Explorer::learn`]): they open again further down where they can (see
    /// [`Probe::enter`]). Only ever looked up, never listed.
    needs: BTreeSet<(TypeId, Open)>,
    /// The containers in `needs` only on trial (in a stream, see [`Explorer::learn`], or at a
    /// site, see [`Explorer::give_up`]): what a stream read while one of them changed how it
    /// read is held until they are decided (see [`Explorer::resolve`]).
    trials: Vec<(TypeId, Open)>,
    /// The sites main streams read to their ends would make, held that way.
    held: Vec<HeldSites>,
    /// The containers that closed a recursion after the site in the refused runs forcing a
    /// variant there, last closed last, and those that closed before it (see
    /// [`Explorer::give_up`]).
    turn_closed: Vec<(TypeId, Open)>,
    turn_before: Vec<(TypeId, Open)>,
    /// A container that closed before a site, on trial there for a variant refused at every
    /// turn (see [`Explorer::give_up`]), and those tried so (each once per site and variant).
    site_trial: Option<((TypeId, Open), SiteKey, u32)>,
    site_tried: BTreeSet<(SiteKey, u32, (TypeId, Open))>,
    /// The containers open in the main stream where the last run heading for a site got there
    /// (with that site), and where the run that put the container on trial at its site got
    /// there: a run under the trial that gets to the site's read with others open went
    /// elsewhere (learning the container moved the reads: an enum read inside the tree took the
    /// site's place).
    reach_open: Option<(SiteKey, Vec<(TypeId, Open)>)>,
    trial_open: Option<Vec<(TypeId, Open)>>,
    /// The turns the variant had at the site before the container went on trial there (turns
    /// sized again under the trial go with it), and the containers that closed after the site
    /// in the runs under the trial and were learned there: on trial with it, kept or dropped
    /// with it.
    trial_turns: u32,
    site_extra: Vec<(TypeId, Open)>,
    /// The turns of the variant forced now that were refused before the site: they run again
    /// with the reads before the site on the route once the other turns are used up. Then so
    /// do those that turned the reads before the site and were refused at or after it (`late`),
    /// when some turn was refused before it (`refused_before`: the reads before it are checked
    /// against each other, so a turn may have been refused for those and not the reads after).
    skipped: Vec<u32>,
    late: Vec<u32>,
    refused_before: bool,
}

/// What a main stream read to its end under value set `profile` would add to the sites (its
/// picks), held while the containers on trial `keys` changed how it read.
struct HeldSites {
    keys: Vec<(TypeId, Open)>,
    profile: u8,
    picks: Vec<(usize, u32)>,
}

/// A finished record (with the enums met in it and the value sets it gave, see [`Var::firm`]),
/// held while the containers on trial `keys` changed how its stream read.
#[derive(Clone)]
struct HeldRecord {
    keys: Vec<(TypeId, Open)>,
    buf: String,
    kids: Vec<usize>,
    bits: u8,
}

/// The `n`-th enum read of the main stream read under value set `profile`, when it is of type
/// `label`: `(profile, n, label)`.
type SiteKey = (u8, u32, usize);

/// An enum read of the main stream. A hand-written impl may read another layout after each
/// variant of an enum (a version tag), so the runs take every usable variant there, under the
/// value set the site was found with.
#[derive(Default)]
struct Site {
    /// Variants the main stream read to its end after taking them here.
    taken: Bits,
    /// Variants the main stream was refused after, here, whatever the reads after took (see
    /// [`Explorer::steered`]).
    failed: Bits,
    /// The run whose picks lead here (in [`Explorer::routes`]).
    route: usize,
    /// Runs that headed here and did not get here or changed nothing: given up at [`MAX_FAILS`].
    misses: u32,
    /// Variants taken here before a container was learned for good at another site, to be
    /// taken again with it (see [`Explorer::give_up`]): steered to again like untaken ones,
    /// but a trace that ends before they are does not count as cut for them.
    retake: Bits,
}

/// The site a run heads for, and how.
#[derive(Clone, Copy)]
struct Steer {
    site: SiteKey,
    /// The site whose variants left started the runs narrowing down a refusal: misses count
    /// against it.
    from: SiteKey,
    reached: bool,
    /// The path went elsewhere (the impl read other enums than the route says).
    lost: bool,
    /// Take this variant there (instead of an untaken one).
    force: Option<u32>,
    /// The reads after the site before the `until`-th take untaken variants; the others take
    /// one by `turn` (see [`Explorer::tail`]).
    until: u32,
    turn: u32,
    /// Turns a forced variant gets before it is failed there, and the longest rotation of the
    /// reads that turn (see [`Explorer::turns`]); whether the reads before the site turn too,
    /// and the longest rotation of those after it (what the turns come down to when turning
    /// the reads before loses the way).
    turns: u32,
    width: u32,
    before: bool,
    after: u32,
    /// This turn runs again with the reads before the site on the route: turning them got it
    /// refused (before the site, or after it while another turn was refused before it), and
    /// the reads after it still need the turn (see [`Explorer::skipped`]).
    once: bool,
    /// A run with the reads before the site on the route was refused before any read after it:
    /// the reads after it do not matter (such a turn does not run again).
    deaf: bool,
    /// The turns started again after a container was learned at the site: they were sized by a
    /// run that its closing refused before the reads after the site, so the first run that
    /// gets further sizes them again (see [`Explorer::steered`]).
    resize: bool,
}

impl Steer {
    fn to(site: SiteKey, window: u32) -> Self {
        let until = site.1.saturating_add(window);
        Steer {
            site,
            from: site,
            reached: false,
            lost: false,
            force: None,
            until,
            turn: 0,
            turns: 0,
            width: 0,
            before: false,
            after: 0,
            once: false,
            deaf: false,
            resize: false,
        }
    }
}

/// What a main-stream read is to a run heading for a site.
enum Steering {
    /// Nothing (or not the main stream): chosen as usual.
    Elsewhere,
    /// Take this: the route's pick on the way, the variant forced at the site, or after it a
    /// variant of the read's rotation.
    Pick(Pick),
    /// A site where an untaken variant is taken (unless there is one to explore).
    Untaken(SiteKey),
}

/// A set of variant indices.
#[derive(Default, Clone)]
struct Bits(Vec<u64>);

impl Bits {
    fn has(&self, i: u32) -> bool {
        self.0.get((i / 64) as usize).is_some_and(|w| w >> (i % 64) & 1 == 1)
    }
    /// Adds `i`; `true` when it was not in.
    fn set(&mut self, i: u32) -> bool {
        let w = (i / 64) as usize;
        if self.0.len() <= w {
            self.0.resize(w + 1, 0);
        }
        let old = self.0[w];
        self.0[w] |= 1 << (i % 64);
        old != self.0[w]
    }
    fn clear(&mut self, i: u32) {
        if let Some(w) = self.0.get_mut((i / 64) as usize) {
            *w &= !(1 << (i % 64));
        }
    }
    fn word(&self, w: usize) -> u64 {
        self.0.get(w).copied().unwrap_or(0)
    }
    /// Both sets together.
    fn or(&self, other: &Bits) -> Bits {
        Bits((0..self.0.len().max(other.0.len())).map(|w| self.word(w) | other.word(w)).collect())
    }
}

struct Ty {
    /// `enum{A,B}`
    key: String,
    vars: Vec<Var>,
    /// Shallowest depth the type was met at.
    min_depth: usize,
    /// Variants never explored, and explored ones that are not finished and not hopeless.
    untried: BTreeSet<u32>,
    pending: BTreeSet<u32>,
    /// Variants usable to get past the type (and which), and variants left to explore.
    usable: usize,
    usable_bits: Bits,
    open: usize,
}

impl Ty {
    fn new(names: &[&str]) -> Self {
        let mut key = String::from("enum{");
        for (i, n) in names.iter().enumerate() {
            if i > 0 {
                key.push(',');
            }
            esc(&mut key, n);
        }
        key.push('}');
        let n = names.len();
        Ty {
            key,
            vars: (0..n).map(|_| Var::default()).collect(),
            min_depth: usize::MAX,
            untried: (0..n as u32).collect(),
            pending: BTreeSet::new(),
            usable: 0,
            usable_bits: Bits::default(),
            open: n,
        }
    }

    /// Updates the sets and counts after variant `v` changed; `true` when it became (or stopped
    /// being) open or usable.
    fn refresh(&mut self, v: usize) -> bool {
        let min_depth = self.min_depth;
        let Some(x) = self.vars.get_mut(v) else { return false };
        let (open, usable) = (x.open(min_depth), x.usable());
        let flipped = open != x.is_open || usable != x.is_usable;
        if open != x.is_open {
            x.is_open = open;
            if open { self.open += 1 } else { self.open -= 1 }
        }
        let i = v as u32;
        if usable != x.is_usable {
            x.is_usable = usable;
            if usable {
                self.usable += 1;
                self.usable_bits.set(i);
            } else {
                self.usable -= 1;
                self.usable_bits.clear(i);
            }
        }
        if x.tried {
            self.untried.remove(&i);
        }
        if x.tried && !x.complete() && !x.hopeless() {
            self.pending.insert(i);
        } else {
            self.pending.remove(&i);
        }
        flipped
    }
}

/// A stream: one variant's content, or the main stream.
#[derive(Clone)]
struct Var {
    /// Some run explored it under one of the [`PROFILES`].
    tried: bool,
    /// The impl rejected this variant index: there is no such variant.
    absent: bool,
    /// Runs that stopped inside it (no usable variant, depth) while [`Explorer::usable`] was
    /// `epoch`, and the shallowest depth of those.
    fails: u32,
    failed_at: usize,
    epoch: usize,
    /// Value sets it was read to its end under, and value sets the impl rejected in it. `firm`:
    /// those read to its end in runs not held (see `held`); the others come from held records.
    oks: u8,
    rejects: u8,
    firm: u8,
    /// Per value set: rejections after the stream chose variants, each retried with others
    /// (see [`RETRIES`]).
    soft: [u8; PROFILES as usize],
    /// Value sets it was refused under in runs that closed a recursion (see `closed`): read
    /// again when one of those containers is learned or dropped (see [`Explorer::reopen`]).
    shut: u8,
    /// The variants the first run that read it to its end took, in read order.
    good: Option<Vec<(usize, u32)>>,
    /// Closure learning (see [`Explorer::learn`]): the sequences and maps that closed a
    /// recursion empty in its refused runs since it was last read again, in the order they last
    /// closed; the ones it learned last and has not been read to its end with yet (on trial);
    /// the ones it learned and dropped; whether it learned all of those together.
    closed: Vec<(TypeId, Open)>,
    trial: Vec<(TypeId, Open)>,
    dropped: Vec<(TypeId, Open)>,
    all: bool,
    /// Finished records of runs where containers on trial changed how it read (see
    /// [`Explorer::resolve`]).
    held: Vec<HeldRecord>,
    /// Read to its end under [`BARE`] (`Some(true)`), or that failed, and the enums met then.
    bare: Option<bool>,
    bare_kids: Vec<usize>,
    /// Distinct finished records (from explored and replayed runs alike).
    records: Vec<String>,
    /// Labels of the enums met directly in the finished records.
    kids: Vec<usize>,
    /// Longest unfinished record.
    partial: String,
    /// What [`Ty::refresh`] last counted.
    is_open: bool,
    is_usable: bool,
}

impl Default for Var {
    fn default() -> Self {
        Var {
            tried: false,
            absent: false,
            fails: 0,
            failed_at: usize::MAX,
            epoch: 0,
            oks: 0,
            rejects: 0,
            firm: 0,
            soft: [0; PROFILES as usize],
            shut: 0,
            good: None,
            closed: Vec::new(),
            trial: Vec::new(),
            dropped: Vec::new(),
            all: false,
            held: Vec::new(),
            bare: None,
            bare_kids: Vec::new(),
            records: Vec::new(),
            kids: Vec::new(),
            partial: String::new(),
            is_open: true,
            is_usable: false,
        }
    }
}

impl Var {
    /// Read to its end under every value set it accepts (or no such variant).
    fn complete(&self) -> bool {
        self.absent || (self.oks != 0 && (self.oks | self.rejects) == ALL)
    }
    /// Rejected under every value set.
    fn hopeless(&self) -> bool {
        !self.absent && self.oks == 0 && self.rejects == ALL
    }
    /// Rejected under every value set, or decided under every one and rejected under one in
    /// runs that closed a recursion (a path only some value sets lead to): see
    /// [`Explorer::learn`].
    fn stuck(&self) -> bool {
        self.hopeless() || (!self.absent && (self.oks | self.rejects) == ALL && self.rejects & self.shut != 0)
    }
    /// Reads it again under the value sets it was refused under in runs that closed a
    /// recursion.
    fn unshut(&mut self) {
        self.rejects &= !self.shut;
        for p in 0..PROFILES {
            if self.shut & (1 << p) != 0 {
                self.soft[usize::from(p)] = 0;
            }
        }
        self.shut = 0;
    }
    /// Known to end: can be replayed to get past its enum.
    fn usable(&self) -> bool {
        !self.absent && (self.oks != 0 || self.bare == Some(true))
    }
    /// The next value set to explore it under.
    fn next_profile(&self) -> Option<u8> {
        (0..PROFILES).find(|p| (self.oks | self.rejects) & (1 << p) == 0)
    }
    /// The value set to replay it with: the varied one where accepted (it reads three elements
    /// per sequence, so a run meets more enums), else the first accepted, else [`BARE`].
    fn replay_profile(&self) -> u8 {
        if self.oks & 0b10 != 0 { 1 } else { (0..PROFILES).find(|p| self.oks & (1 << p) != 0).unwrap_or(BARE) }
    }
    /// Worth exploring again at `depth`.
    fn retry(&self, depth: usize) -> bool {
        self.tried && !self.complete() && !self.hopeless() && (self.fails < MAX_FAILS || depth < self.failed_at)
    }
    /// Left to explore for a type first met at `min_depth` (what the runs aim at).
    fn open(&self, min_depth: usize) -> bool {
        !self.tried || (!self.complete() && !self.hopeless() && (self.fails < MAX_FAILS || self.failed_at > min_depth))
    }
    fn keep(&mut self, buf: String) {
        if buf.len() > self.partial.len() {
            self.partial = buf;
        }
    }
    /// Adds a finished record and the enums met in it.
    fn add(&mut self, buf: String, kids: &[usize]) {
        if !self.records.contains(&buf) {
            self.records.push(buf);
        }
        self.kids.extend(kids);
        self.kids.sort_unstable();
        self.kids.dedup();
    }
    /// Adds a finished record that gave value sets `bits` (none for a replay), or holds it while
    /// the containers on trial `keys` changed how the stream read (see [`Explorer::resolve`]).
    fn record(&mut self, buf: String, kids: Vec<usize>, bits: u8, keys: Vec<(TypeId, Open)>) {
        if keys.is_empty() {
            self.firm |= bits;
            self.add(buf, &kids);
        } else if let Some(h) = self.held.iter_mut().find(|h| h.buf == buf && h.keys == keys) {
            h.bits |= bits;
        } else {
            self.held.push(HeldRecord { keys, buf, kids, bits });
        }
    }
    /// Decides its held records (`decide` tells, for a record's containers on trial, whether
    /// they were all kept, one was dropped, or it is too early, see [`Explorer::resolve`]): a
    /// record whose containers were kept is added; one with a container dropped is forgotten,
    /// and the value sets only forgotten records gave are read again. `true` when anything
    /// changed.
    fn decide(&mut self, decide: impl Fn(&mut Vec<(TypeId, Open)>) -> Option<bool>) -> bool {
        if self.held.is_empty() {
            return false;
        }
        let before = (self.oks, self.records.len(), self.kids.len(), self.held.len());
        let mut forgot = false;
        for mut h in std::mem::take(&mut self.held) {
            match decide(&mut h.keys) {
                None => self.held.push(h),
                Some(true) => {
                    self.firm |= h.bits;
                    self.add(h.buf, &h.kids);
                }
                Some(false) => forgot = true,
            }
        }
        if forgot {
            self.oks = self.firm | self.held.iter().fold(0, |b, h| b | h.bits);
        }
        before != (self.oks, self.records.len(), self.kids.len(), self.held.len())
    }
    /// Records how a stream read under `profile` ended; `true` when anything changed.
    fn settle(&mut self, mut c: Ctx, profile: u8, outcome: Outcome, depth: usize, epoch: usize) -> bool {
        let before = (
            (self.tried, self.oks, self.rejects, self.soft, self.bare),
            (self.fails, self.failed_at, self.epoch),
            (self.records.len(), self.kids.len() + self.bare_kids.len(), self.partial.len(), self.held.len()),
        );
        if profile >= PROFILES {
            // Options empty: only whether it ends counts (and the enums it needs to).
            match outcome {
                Outcome::Ok => {
                    self.bare = Some(true);
                    self.bare_kids.extend(&c.kids);
                    self.bare_kids.sort_unstable();
                    self.bare_kids.dedup();
                }
                Outcome::Failed => {}
                _ => self.bare = self.bare.or(Some(false)),
            }
        } else {
            let (bit, p) = (1u8 << profile, usize::from(profile));
            self.tried = true;
            match outcome {
                Outcome::Ok => {
                    // A stream that read no values reads the same under every value set, unless
                    // it chose variants (each value set replays others: see `Explorer::choose`).
                    let bits = if c.values == 0 && !c.chose { ALL } else { bit };
                    // The containers on trial are kept once the stream gets through where it
                    // was refused (see `Explorer::learn`).
                    if bits & !self.oks != 0 {
                        self.trial.clear();
                    }
                    self.oks |= bits;
                    if self.good.is_none() {
                        self.good = Some(std::mem::take(&mut c.picks));
                    }
                    self.record(c.buf, c.kids, bits, c.trialed);
                }
                Outcome::Rejected => {
                    for &key in &c.closed {
                        self.closed.retain(|k| *k != key);
                        self.closed.push(key);
                    }
                    if self.oks & bit == 0 {
                        if !c.closed.is_empty() {
                            self.shut |= bit;
                        }
                        // Rejected after choosing variants: maybe for a variant, not the values.
                        let tries = RETRIES.len() + usize::from(self.good.is_some());
                        if c.chose && usize::from(self.soft[p]) < tries {
                            self.soft[p] += 1;
                        } else {
                            self.rejects |= bit;
                        }
                    }
                    self.keep(c.buf);
                }
                Outcome::Charged => {
                    if self.epoch != epoch {
                        (self.fails, self.failed_at, self.epoch) = (0, usize::MAX, epoch);
                    }
                    self.fails += 1;
                    self.failed_at = self.failed_at.min(depth);
                    self.keep(c.buf);
                }
                Outcome::Failed => self.keep(c.buf),
            }
        }
        before
            != (
                (self.tried, self.oks, self.rejects, self.soft, self.bare),
                (self.fails, self.failed_at, self.epoch),
                (self.records.len(), self.kids.len() + self.bare_kids.len(), self.partial.len(), self.held.len()),
            )
    }
    /// The enums a replay of it meets: under a value set where it ended under one, else bare.
    fn replay_kids(&self) -> &[usize] {
        if self.oks != 0 { &self.kids } else { &self.bare_kids }
    }
}

/// How an explored stream ended.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Outcome {
    /// Read to its end.
    Ok,
    /// The impl rejected its values, swallowed an error in it, or it overran the run's nodes:
    /// that value set is skipped for it.
    Rejected,
    /// The probe stopped inside it (no usable variant, depth): counts against it.
    Charged,
    /// Failed inside a stream explored deeper, which took the blame.
    Failed,
}

/// The variant a run takes at an enum, whether to record it, and the value set to read it with.
#[derive(Clone, Copy)]
struct Pick {
    variant: u32,
    explore: bool,
    profile: u8,
}

impl Explorer {
    fn label(&mut self, (tid, name, variants): EnumId) -> usize {
        let known = self.labels.entry(tid).or_default();
        if let Some(&(_, _, l)) = known.iter().find(|(n, v, _)| same(*n, name) && same(*v, variants)) {
            return l;
        }
        let l = self.types.len();
        known.push((name, variants, l));
        self.types.push(Ty::new(variants));
        self.generation += 1;
        self.shape += 1;
        l
    }

    /// Type `label` was met at `depth`.
    fn met(&mut self, label: usize, depth: usize) {
        if let Some(t) = self.types.get_mut(label)
            && depth < t.min_depth
        {
            t.min_depth = depth;
            for v in 0..t.vars.len() {
                t.refresh(v);
            }
            self.generation += 1;
            self.shape += 1;
        }
    }

    /// The variant to take at an enum of type `label` met at `depth` with `ctx` open; `None`
    /// stops the run (no variant is known to end, or explored variants nest too deep).
    fn choose(&mut self, label: usize, ctx: &[Ctx], depth: usize) -> Option<Pick> {
        let nested = ctx.iter().filter(|c| c.explore).count();
        let on_stack = |v: u32, explored: bool| ctx.iter().any(|c| c.label == Some(label) && c.variant == v && (c.explore || !explored));
        // The stream reading the enum, when it is recorded (the main one or explored), takes
        // its replayed variants in turn by value set, so a hand-written impl that reads a path
        // per variant shows several. One retrying a value set it was refused under after it
        // chose variants takes the variants of the first run that read it to its end (they
        // pass its checks), then the lowest variants by the retry (see RETRIES); from the third
        // retry on, a variant not explored yet or not finished is explored instead. A finished variant replayed takes the
        // variants of that first run too, where they sit lower than it (so the replay ends).
        let (soft, turn, good, replayed) = match ctx.last() {
            Some(c) if c.profile < PROFILES && (c.label.is_none() || c.explore) => {
                let x = match c.label {
                    None => Some(&self.main),
                    Some(l) => self.types.get(l).and_then(|t| t.vars.get(c.variant as usize)),
                };
                let bit = 1u8 << c.profile;
                let soft = x.filter(|x| x.oks & bit == 0).map_or(0, |x| usize::from(x.soft[usize::from(c.profile)]));
                let good = x.and_then(|x| x.good.as_ref()).map(|g| g.get(c.picks.len()).copied());
                (soft, usize::from(c.profile), good, false)
            }
            Some(c) if c.profile < PROFILES => {
                let x = c.label.and_then(|l| self.types.get(l)).and_then(|t| t.vars.get(c.variant as usize));
                (0, 0, x.and_then(|x| x.good.as_ref()).map(|g| g.get(c.picks.len()).copied()), true)
            }
            _ => (0, 0, None, false),
        };
        let at_site = match self.steering(label, ctx) {
            Steering::Pick(pick) => return Some(pick),
            Steering::Untaken(key) => Some(key),
            Steering::Elsewhere => None,
        };
        let replay_good = match (good, ctx.last()) {
            (Some(Some((l, v))), Some(c)) if replayed && l == label => {
                self.refresh_heights();
                let h = &self.heights.1;
                let height = |l: usize, v: u32| h.get(l).and_then(|h| h.vars.get(v as usize).copied().flatten());
                match (height(l, v), c.label.and_then(|up| height(up, c.variant))) {
                    (Some((low, bare)), Some((high, _))) if low < high => Some((v, bare)),
                    _ => None,
                }
            }
            _ => None,
        };
        let t = self.types.get(label)?;
        let fits = |good: Option<Option<(usize, u32)>>| match good {
            Some(Some((l, v))) if l == label && t.usable_bits.has(v) => {
                Some(Pick { variant: v, explore: false, profile: t.vars[v as usize].replay_profile() })
            }
            _ => None,
        };
        // Past MAX_NESTED a type is explored only while none of its variants is usable, and a
        // type being read already (a recursive dive) only up to MAX_DIVE.
        let recursive = ctx.iter().any(|c| c.label == Some(label));
        let deeper = nested < MAX_NESTED || (t.usable == 0 && (!recursive || nested < MAX_DIVE));
        let untried = if deeper { t.untried.iter().copied().find(|&v| !on_stack(v, true)) } else { None };
        // A retry may want a variant explored but not read to its end yet (refused under the
        // value set it was explored with): it is explored again like one not explored yet.
        let pending = |t: &Ty| t.pending.iter().copied().find(|&v| t.vars[v as usize].retry(depth) && !on_stack(v, true));
        let untried = untried.or_else(|| if deeper && soft > 0 { pending(t) } else { None });
        let r = (soft.saturating_sub(1)).saturating_sub(usize::from(good.is_some()));
        if soft > 0 && t.usable > 0 && (untried.is_none() || r < 2) {
            if soft == 1
                && let Some(pick) = fits(good)
            {
                return Some(pick);
            }
            let picks = ctx.last().map_or(&[][..], |c| c.picks.as_slice());
            let k = match RETRIES.get(r).copied().unwrap_or(Retry::Apart(r)) {
                Retry::Apart(o) => o + picks.iter().filter(|(l, _)| *l == label).count(),
                Retry::Same(o) => o,
                Retry::Along(o) => o + picks.len(),
            };
            return self.lowest(label, k);
        }
        if deeper {
            let found = untried.or_else(|| pending(t));
            if let Some(v) = found {
                let profile = t.vars[v as usize].next_profile().unwrap_or(0);
                // Explored at a site: untaken there unless it was taken or failed there already.
                if let Some(key) = at_site
                    && self.sites.get(&key).is_some_and(|s| !s.taken.has(v) && !s.failed.has(v))
                {
                    self.untaken.push((key, v));
                }
                return Some(Pick { variant: v, explore: true, profile });
            }
        }
        if t.usable == 0 {
            // No variant is known to end: read one with options and sequences empty (once each)
            // to learn one that does, as a type whose every variant recurses through an option
            // or a sequence ends no other way; else the run stops.
            let again = ctx.iter().any(|c| c.label == Some(label) && c.profile == BARE);
            if again {
                return None;
            }
            let bare = t.vars.iter().position(|x| !x.absent && x.bare.is_none());
            return bare.map(|v| Pick { variant: v as u32, explore: true, profile: BARE });
        }
        if let Some(key) = at_site {
            // The lowest usable variant not taken here yet.
            self.refresh_heights();
            let order = self.heights.1.get(label).map_or(&[][..], |h| h.order.as_slice());
            let site = self.sites.get(&key)?;
            if let Some(&v) = order.iter().find(|&&v| !site.taken.has(v) && !site.failed.has(v)) {
                self.untaken.push((key, v));
                let x = &self.types[label].vars[v as usize];
                return Some(Pick { variant: v, explore: false, profile: x.replay_profile() });
            }
        }
        let t = &self.types[label];
        let min_depth = t.min_depth;
        if !self.no_leads && nested == 0 && depth <= min_depth.saturating_add(LEADS_SLACK) {
            self.refresh_dists();
            let (t, dist) = (&self.types[label], &self.dists.1);
            if dist.get(label).copied().flatten().is_some()
                && let Some((_, v)) = (0..t.vars.len() as u32)
                    .filter(|&v| t.vars[v as usize].is_usable && !on_stack(v, false))
                    .filter_map(|v| {
                        t.vars[v as usize].replay_kids().iter().filter_map(|k| dist.get(*k).copied().flatten()).min().map(|d| (d, v))
                    })
                    .min()
            {
                return Some(Pick { variant: v, explore: false, profile: t.vars[v as usize].replay_profile() });
            }
        }
        if let Some((v, bare)) = replay_good {
            let profile = if bare { BARE } else { self.types[label].vars[v as usize].replay_profile() };
            return Some(Pick { variant: v, explore: false, profile });
        }
        self.lowest(label, turn)
    }

    /// What a read of type `label` with `ctx` open is to the run heading for a site
    /// ([`Explorer::steer`]); only main-stream reads are anything. A read the route did not
    /// expect loses the way.
    fn steering(&mut self, label: usize, ctx: &[Ctx]) -> Steering {
        let ([main], Some(steer)) = (ctx, self.steer) else { return Steering::Elsewhere };
        if steer.lost {
            return Steering::Elsewhere;
        }
        let n = main.picks.len() as u32;
        let (profile, at, target) = steer.site;
        let key = (profile, n, label);
        let replay = |ex: &Self, v: u32| Pick { variant: v, explore: false, profile: ex.types[label].vars[v as usize].replay_profile() };
        if steer.reached {
            // After the site: the reads before `until` take untaken variants (several sites per
            // run); the others take one by the turn, so that a refusal can be narrowed down to
            // one read. A read that is no site (no run that got through read it) turns with a
            // forced variant's later turns too, once its type has no variant left to explore.
            let Some(site) = self.sites.get(&key) else {
                if steer.force.is_none() || steer.turn == 0 || self.types.get(label).is_none_or(|t| !t.untried.is_empty()) {
                    return Steering::Elsewhere;
                }
                return self.lowest(label, Self::turned(&steer, n) as usize).map_or(Steering::Elsewhere, Steering::Pick);
            };
            if n < steer.until && self.pending(label, site) {
                return Steering::Untaken(key);
            }
            return self.tail(&steer, key).map_or(Steering::Elsewhere, |v| Steering::Pick(replay(self, v)));
        }
        if n == at && label == target {
            let open: Vec<(TypeId, Open)> = main.open.iter().map(|(k, _)| *k).collect();
            let trial_here = self.site_trial.is_some_and(|(_, site, v)| site == steer.site && Some(v) == steer.force);
            if trial_here && self.trial_open.as_ref().is_some_and(|o| *o != open) {
                self.steer = Some(Steer { lost: true, ..steer });
                return Steering::Elsewhere;
            }
            self.reach_open = Some((steer.site, open));
            self.steer = Some(Steer { reached: true, ..steer });
            return match steer.force {
                Some(v) if self.types.get(label).is_some_and(|t| t.usable_bits.has(v)) => {
                    self.untaken.push((steer.site, v));
                    Steering::Pick(replay(self, v))
                }
                _ => Steering::Untaken(steer.site),
            };
        }
        // Before the site: the route, which a forced variant's later turns turn too (a check
        // may need particular variants before it).
        if n < at
            && steer.before
            && !steer.once
            && steer.turn > 0
            && self.sites.contains_key(&key)
            && let Some(v) = self.tail(&steer, key)
        {
            return Steering::Pick(replay(self, v));
        }
        let routed = (n < at)
            .then(|| self.sites.get(&steer.site).and_then(|s| self.routes.get(s.route)).and_then(|r| r.get(n as usize)))
            .flatten()
            .copied()
            .filter(|&(l, v)| l == label && self.types.get(l).is_some_and(|t| t.usable_bits.has(v)));
        if let Some((_, v)) = routed {
            return Steering::Pick(replay(self, v));
        }
        self.steer = Some(Steer { lost: true, ..steer });
        Steering::Elsewhere
    }

    /// The variant a read at site `key` around the site of `steer` takes when it takes no
    /// untaken one. Turn 0 replays the route the site was found by (its picks there passed
    /// together); the later ones take the rotation by [`Explorer::turned`].
    fn tail(&mut self, steer: &Steer, key: SiteKey) -> Option<u32> {
        let (turn, n) = (steer.turn, key.1);
        if turn == 0 {
            let routed = self.sites.get(&steer.site).and_then(|s| self.routes.get(s.route)).and_then(|r| r.get(n as usize)).copied();
            if let Some((l, v)) = routed
                && l == key.2
                && self.types.get(l).is_some_and(|t| t.usable_bits.has(v))
            {
                return Some(v);
            }
            return self.rotation(key, 0);
        }
        self.rotation(key, Self::turned(steer, n))
    }

    /// The place in its rotation the `n`-th read takes at a turn after the first (see
    /// [`Explorer::tail`]): `a + b * n`, with `b` 0 (lockstep) for `a` in `0..width`, then
    /// each stride `b` in `1..width` (two reads a stride apart differ by it), for every `a` when
    /// the rotations are short (every pair of variants at two reads in a row), else one.
    fn turned(steer: &Steer, n: u32) -> u32 {
        let (turn, width) = (steer.turn.max(1), steer.width.max(1));
        let (a, b) = if turn <= width {
            (turn - 1, 0)
        } else {
            let j = turn - width - 1;
            if width <= FULL_TURNS { (j % width, 1 + j / width) } else { (j, 1 + j) }
        };
        a.wrapping_add(b.wrapping_mul(n))
    }

    /// The `turn`-th variant (wrapping) of the rotation at site `key`: the variants taken there,
    /// then the other usable ones not failed there, each lowest first.
    fn rotation(&mut self, key: SiteKey, turn: u32) -> Option<u32> {
        self.refresh_heights();
        let order = self.heights.1.get(key.2).map_or(&[][..], |h| h.order.as_slice());
        let site = self.sites.get(&key)?;
        let taken = order.iter().copied().filter(|&v| site.taken.has(v));
        let rest = order.iter().copied().filter(|&v| !site.taken.has(v) && !site.failed.has(v));
        let len = taken.clone().count() + rest.clone().count();
        taken.chain(rest).nth(turn as usize % len.max(1))
    }

    /// The longest rotation of the reads that turn when variant `v` is forced at site `key`
    /// (refused at the `fail`-th read of a run that read the enums `labels`): the route's
    /// before the site, and the sites and the run's reads after it before the refusal (a read
    /// that is no site turns through its type's finished variants); and of those after it.
    /// None turn when `v` was refused at every turn at another site already.
    fn widths(&mut self, key: SiteKey, v: u32, fail: Option<u32>, labels: &[usize]) -> (u32, u32) {
        if self.failing.contains(&(key.0, key.2, v)) {
            return (0, 0);
        }
        let (from, end) = (key.1.saturating_add(1), fail.unwrap_or(u32::MAX));
        self.refresh_heights();
        let (sites, heights, types) = (&self.sites, &self.heights.1, &self.types);
        let len = |k: SiteKey| match sites.get(&k) {
            Some(site) => {
                let order = heights.get(k.2).map_or(&[][..], |h| h.order.as_slice());
                order.iter().filter(|&&v| site.taken.has(v) || !site.failed.has(v)).count() as u32
            }
            None => types.get(k.2).map_or(0, |t| t.usable as u32),
        };
        let route = sites.get(&key).and_then(|s| self.routes.get(s.route)).map_or(&[][..], |r| r.as_slice());
        let before = route.iter().take(key.1 as usize).enumerate().map(|(n, &(l, _))| len((key.0, n as u32, l)));
        let after = sites.range((key.0, from, 0)..(key.0, end, 0)).map(|(k, _)| len(*k));
        let read =
            labels.iter().enumerate().skip(from as usize).take_while(|(n, _)| (*n as u32) < end).map(|(n, &l)| len((key.0, n as u32, l)));
        let after = after.chain(read).max().unwrap_or(0);
        (before.max().unwrap_or(0).max(after), after)
    }

    /// The turns a forced variant gets when the reads that turn rotate through up to `width`
    /// variants: the route, then each rotation in lockstep, then by strides (see
    /// [`Explorer::turned`]).
    fn turns(width: u32) -> u32 {
        match width {
            0 | 1 => 1 + width,
            w if w <= FULL_TURNS => 1 + w * w,
            w => 2 * w,
        }
    }

    /// The `k`-th usable variant of `label` from the lowest (wrapping), replayed.
    fn lowest(&mut self, label: usize, k: usize) -> Option<Pick> {
        self.refresh_heights();
        let h = self.heights.1.get(label)?;
        let v = *h.order.get(k % h.order.len().max(1))?;
        // Replayed the way it ends lowest: a variant that recurses through an option ends bare.
        let bare = h.vars.get(v as usize).copied().flatten().is_some_and(|(_, bare)| bare);
        let profile = if bare { BARE } else { self.types[label].vars[v as usize].replay_profile() };
        Some(Pick { variant: v, explore: false, profile })
    }

    /// Per type: the height of each usable variant (1 + the tallest enum below it), by fixpoint;
    /// replaying the lowest variant at every level always ends.
    fn refresh_heights(&mut self) {
        if self.heights.0 == self.shape && self.heights.1.len() == self.types.len() {
            return;
        }
        let mut h: Vec<Heights> =
            self.types.iter().map(|t| Heights { min: None, vars: vec![None; t.vars.len()], order: Vec::new() }).collect();
        loop {
            let mut changed = false;
            // Types found later sit lower, mostly: from the last up, one pass does most of it.
            for (l, t) in self.types.iter().enumerate().rev() {
                for (v, x) in t.vars.iter().enumerate().filter(|(_, x)| x.usable()) {
                    let below = |kids: &[usize]| -> Option<u32> {
                        kids.iter().try_fold(0, |m, k| h.get(*k).and_then(|hk| hk.min).map(|hk| m.max(hk))).map(|b| b + 1)
                    };
                    let real = if x.oks != 0 { below(&x.kids) } else { None };
                    let bare = if x.bare == Some(true) { below(&x.bare_kids) } else { None };
                    let best = match (real, bare) {
                        (Some(r), Some(b)) if b < r => Some((b, true)),
                        (Some(r), _) => Some((r, false)),
                        (None, b) => b.map(|b| (b, true)),
                    };
                    if let Some((hv, bare)) = best
                        && h[l].vars[v].is_none_or(|(old, _)| hv < old)
                    {
                        h[l].vars[v] = Some((hv, bare));
                        h[l].min = Some(h[l].min.map_or(hv, |m| m.min(hv)));
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        for hl in &mut h {
            let mut order: Vec<(u32, u32)> = hl.vars.iter().enumerate().filter_map(|(v, hv)| hv.map(|(hv, _)| (hv, v as u32))).collect();
            order.sort_unstable();
            hl.order = order.into_iter().map(|(_, v)| v).collect();
        }
        self.heights = (self.shape, h);
    }

    /// Per type: how many enums down the closest one with variants left is (0: it has some),
    /// through usable variants; `None` when there is none.
    fn refresh_dists(&mut self) {
        if self.dists.0 == self.shape && self.dists.1.len() == self.types.len() {
            return;
        }
        let mut d: Vec<Option<u32>> = self.types.iter().map(|t| (t.open > 0).then_some(0)).collect();
        loop {
            let mut changed = false;
            for (l, t) in self.types.iter().enumerate().rev() {
                for x in t.vars.iter().filter(|x| x.usable()) {
                    if let Some(m) = x.replay_kids().iter().filter_map(|k| d.get(*k).copied().flatten()).min()
                        && d[l].is_none_or(|old| m + 1 < old)
                    {
                        d[l] = Some(m + 1);
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        self.dists = (self.shape, d);
    }

    fn work_left(&self) -> bool {
        self.types.iter().any(|t| t.open > 0)
    }

    /// Records the end of an explored variant's content (`refused`: by a value the impl
    /// rejected).
    fn finish(&mut self, label: usize, v: u32, c: Ctx, outcome: Outcome, depth: usize, refused: bool) {
        let (epoch, profile) = (self.usable, c.profile);
        let Some(t) = self.types.get_mut(label) else { return };
        let Some(x) = t.vars.get_mut(v as usize) else { return };
        let kids = x.kids.len() + x.bare_kids.len();
        if x.settle(c, profile, outcome, depth, epoch) {
            let changed = if refused || outcome == Outcome::Ok { Self::learn(&mut self.needs, x) } else { Vec::new() };
            if x.fails >= MAX_FAILS && outcome == Outcome::Charged {
                self.dead.push((label, v));
            }
            self.refreshed(label, v as usize, kids);
            self.reopen(&changed);
            self.resolve();
        }
    }

    /// A replayed variant read to its end: its record joins those of the runs that explored it
    /// (a hand-written impl may read another path after another variant below).
    fn replayed(&mut self, label: usize, v: u32, c: Ctx) {
        let Some(x) = self.types.get_mut(label).and_then(|t| t.vars.get_mut(v as usize)) else { return };
        if !x.tried {
            return;
        }
        let (records, kids, held) = (x.records.len(), x.kids.len() + x.bare_kids.len(), x.held.len());
        x.record(c.buf, c.kids, 0, c.trialed);
        if x.records.len() != records || x.kids.len() + x.bare_kids.len() != kids {
            self.refreshed(label, v as usize, kids);
        }
        if self.types[label].vars[v as usize].held.len() != held {
            self.resolve();
        }
    }

    /// Records the end of the main stream (`refused`: by a value the impl rejected).
    fn finish_main(&mut self, c: Ctx, profile: u8, outcome: Outcome, refused: bool) {
        let (picks, keys) = (c.picks.clone(), c.trialed.clone());
        if self.main.settle(c, profile, outcome, 0, 0) {
            if refused || outcome == Outcome::Ok {
                let changed = Self::learn(&mut self.needs, &mut self.main);
                self.reopen(&changed);
            }
            self.generation += 1;
        }
        // A bare run (options empty) only replays the main stream: it makes no sites.
        if outcome == Outcome::Ok && profile < PROFILES {
            if keys.is_empty() {
                self.make_sites(profile, picks);
            } else {
                self.held.push(HeldSites { keys, profile, picks });
            }
        }
        self.resolve();
    }

    /// What was held while containers were on trial (see [`Ctx::trialed`]): a container still on
    /// trial keeps it held; once all of its containers were kept (learned, not on trial), it
    /// counts as if read so in the first place; when one was dropped (not learned), it is
    /// forgotten with the value sets only it gave, which are read again. A trial dropped so
    /// leaves no trace in the other streams' records or the sites, and one kept leaves what it
    /// would have left all along.
    fn resolve(&mut self) {
        let mut trials = std::mem::take(&mut self.trials);
        trials.clear();
        // In the order the streams hold them (never by TypeId, which differs between builds).
        let all = self.main.trial.iter().chain(self.types.iter().flat_map(|t| t.vars.iter().flat_map(|x| x.trial.iter())));
        for key in all.chain(self.site_trial.as_ref().map(|(k, _, _)| k)).chain(self.site_extra.iter()) {
            if !trials.contains(key) {
                trials.push(*key);
            }
        }
        self.trials = trials;
        let (needs, trials) = (&self.needs, &self.trials);
        let decide = |keys: &mut Vec<(TypeId, Open)>| -> Option<bool> {
            if keys.iter().any(|k| !needs.contains(k)) {
                return Some(false);
            }
            keys.retain(|k| trials.contains(k));
            keys.is_empty().then_some(true)
        };
        let mut changed = Vec::new();
        if self.main.decide(decide) {
            self.generation += 1;
        }
        for (l, t) in self.types.iter_mut().enumerate() {
            for (v, x) in t.vars.iter_mut().enumerate() {
                let kids = x.kids.len() + x.bare_kids.len();
                if x.decide(decide) {
                    changed.push((l, v, kids));
                }
            }
        }
        let (mut go, mut forgot) = (Vec::new(), Vec::new());
        self.held.retain_mut(|h| match decide(&mut h.keys) {
            None => true,
            Some(kept) => {
                let picks = (h.profile, std::mem::take(&mut h.picks));
                if kept {
                    go.push(picks)
                } else {
                    forgot.push(picks)
                }
                false
            }
        });
        // The sites those runs headed for were not used up by them (their picks were held, so
        // the runs after them repeated them): they are steered again.
        for (profile, picks) in forgot {
            for (n, &(label, _)) in picks.iter().enumerate() {
                let key = (profile, n as u32, label);
                if let Some(site) = self.sites.get_mut(&key)
                    && site.misses != 0
                {
                    site.misses = 0;
                    self.cursor.0 = self.cursor.0.min(key);
                }
            }
        }
        for (l, v, kids) in changed {
            self.refreshed(l, v, kids);
        }
        for (profile, picks) in go {
            self.make_sites(profile, picks);
        }
    }

    /// The containers still on trial are kept (no run is left that would decide them).
    fn keep_trials(&mut self) {
        if self.trials.is_empty() {
            return;
        }
        for x in std::iter::once(&mut self.main).chain(self.types.iter_mut().flat_map(|t| t.vars.iter_mut())) {
            x.trial.clear();
        }
        self.site_trial = None;
        self.site_extra.clear();
        self.resolve();
    }

    /// The sites of a main stream read to its end under `profile` with `picks`.
    fn make_sites(&mut self, profile: u8, picks: Vec<(usize, u32)>) {
        // Each read is a site of the value set it was read under; new ones lead back here.
        let mut route = None;
        for (n, &(label, v)) in picks.iter().enumerate() {
            let key = (profile, n as u32, label);
            let site = match self.sites.entry(key) {
                Entry::Occupied(e) => e.into_mut(),
                Entry::Vacant(e) => {
                    let r = *route.get_or_insert(self.routes.len());
                    self.cursor.0 = self.cursor.0.min(key);
                    e.insert(Site { route: r, ..Site::default() })
                }
            };
            if site.taken.set(v) {
                self.generation += 1;
            }
        }
        if route.is_some() {
            self.routes.push(picks);
        }
    }

    /// After stream `x` was refused by a value. Once it is stuck (see [`Var::stuck`]), the impl
    /// may need one of the sequences and maps that closed a recursion empty in its refused runs
    /// to hold an element (a non-empty check, or one on a path only some value sets lead to).
    /// So the last one to close that is not learned yet opens again further down from now on
    /// (see [`Probe::enter`]), on trial, and the stream is read again under the value sets it
    /// was refused under. When it is stuck again, that container is dropped for the next one;
    /// once none is left, all those dropped are learned together (two checks): for good by a
    /// stream refused under every value set, else on trial too. Containers on trial are kept
    /// once the stream is read to its end with them under a value set it was refused under;
    /// what other streams read while they were on trial is held till then (see
    /// [`Explorer::resolve`]), so a container dropped leaves no trace. Each is tried once per
    /// stream, so this ends. Returns the containers learned or dropped.
    fn learn(needs: &mut BTreeSet<(TypeId, Open)>, x: &mut Var) -> Vec<(TypeId, Open)> {
        let mut changed = Vec::new();
        let stuck = x.stuck();
        if !stuck && (x.trial.is_empty() || (x.oks | x.rejects) != ALL) {
            return changed;
        }
        // Stuck again, or refused again where it was refused with nothing closing (the values'
        // doing): the containers on trial are dropped.
        for key in std::mem::take(&mut x.trial) {
            needs.remove(&key);
            if !x.dropped.contains(&key) {
                x.dropped.push(key);
            }
            changed.push(key);
        }
        if !stuck {
            return changed;
        }
        if let Some(&key) = x.closed.iter().rev().find(|k| !needs.contains(k) && !x.dropped.contains(k)) {
            needs.insert(key);
            x.trial = vec![key];
            changed.push(key);
        } else if !x.all && x.dropped.len() > 1 {
            x.all = true;
            let new: Vec<(TypeId, Open)> = x.dropped.iter().copied().filter(|k| needs.insert(*k)).collect();
            if x.oks != 0 {
                x.trial.clone_from(&new);
            }
            changed.extend(new);
        } else {
            return changed;
        }
        if x.oks == 0 {
            (x.rejects, x.soft, x.shut) = (0, [0; PROFILES as usize], 0);
        } else {
            x.unshut();
        }
        x.closed.clear();
        changed
    }

    /// After the containers `changed` were learned or dropped: the other streams refused in runs
    /// where one of them closed are read again under the value sets those runs refused (their
    /// refusals may have been the closure's doing, not the values'). Containers change a bounded
    /// number of times, so this ends.
    fn reopen(&mut self, changed: &[(TypeId, Open)]) {
        if changed.is_empty() {
            return;
        }
        let stale = |x: &mut Var| {
            if x.shut == 0 || !x.closed.iter().any(|k| changed.contains(k)) {
                return false;
            }
            x.unshut();
            true
        };
        if stale(&mut self.main) {
            self.generation += 1;
        }
        for l in 0..self.types.len() {
            for v in 0..self.types[l].vars.len() {
                let x = &mut self.types[l].vars[v];
                let kids = x.kids.len() + x.bare_kids.len();
                if stale(x) {
                    self.refreshed(l, v, kids);
                }
            }
        }
    }

    /// Whether `site` (of type `label`) has usable variants neither taken nor failed there.
    fn pending(&self, label: usize, site: &Site) -> bool {
        let Some(t) = self.types.get(label) else { return false };
        t.usable_bits.0.iter().enumerate().any(|(w, u)| u & !(site.taken.word(w) | site.failed.word(w)) != 0)
    }

    /// Whether `site` has usable variants neither taken, failed nor taken before a container was
    /// learned (see [`Site::retake`]): a trace that ends with such a site is cut.
    fn left(&self, label: usize, site: &Site) -> bool {
        let Some(t) = self.types.get(label) else { return false };
        t.usable_bits.0.iter().enumerate().any(|(w, u)| u & !(site.taken.word(w) | site.failed.word(w) | site.retake.word(w)) != 0)
    }

    /// The first site of the main stream with usable variants left to take, not given up on.
    /// Sites before the cursor had none left; usable variants are only ever added, so the
    /// scan starts over only when they grow (or a new site comes before the cursor).
    fn next_site(&mut self) -> Option<SiteKey> {
        if self.cursor.1 != self.usable {
            self.cursor = ((0, 0, 0), self.usable);
        }
        let next = self.sites.range(self.cursor.0..).find(|(k, s)| s.misses < MAX_FAILS && self.pending(k.2, s)).map(|(k, _)| *k);
        self.cursor.0 = next.unwrap_or((u8::MAX, u32::MAX, usize::MAX));
        next
    }

    /// After a run that headed for a site, which ended with `outcome` (the main stream's first
    /// error after `fail` of its reads, when known) and found the trace at `before` (generation
    /// and shape). A refused run is narrowed down to one read by the runs planned next:
    /// - when it took untaken variants at several reads before the error, the next run takes
    ///   them only at the first half of those reads (the others replay the route);
    /// - when at one, that variant is forced there while the other reads take the route,
    ///   then turns of their rotations ([`Explorer::turned`]), one turn per run (a check may
    ///   need particular variants elsewhere, a combination). Refused at every turn, the
    ///   variant is failed there (see [`Explorer::give_up`]). A run that explored something
    ///   new does not use up its turn, and neither does one that turned the reads before the
    ///   site and went elsewhere (it is not a miss; the turns go on with the reads after the
    ///   site only, from the first turn they have not had). One refused before the site is a
    ///   refused turn, run again at the end, and so, after those, is one that turned the reads
    ///   before the site and was refused at or after it (see [`Explorer::skipped`]).
    ///
    /// The window of reads that take untaken variants (per value set) shrinks to what a
    /// refusal narrows down to and doubles with each run that gets through, so checks across
    /// many reads (one spawn per level) do not make every run be narrowed down again. A run
    /// that did not get there, or changed and planned nothing, is a miss of the site that
    /// started it.
    fn steered(
        &mut self,
        steer: Steer,
        outcome: Outcome,
        fail: Option<u32>,
        before: (u64, u64),
        labels: &[usize],
        closed_at: &[((TypeId, Open), u32)],
    ) {
        let untaken = std::mem::take(&mut self.untaken);
        // The containers that closed after the `n`-th enum read in this run (or up to it), when
        // it got to the site and was refused.
        let closed = |n: u32, after: bool| -> Vec<(TypeId, Open)> {
            match outcome {
                Outcome::Rejected if steer.reached => closed_at.iter().filter(|(_, at)| (*at > n) == after).map(|(k, _)| *k).collect(),
                _ => Vec::new(),
            }
        };
        // A container on trial at the site whose route no longer leads there: dropped.
        let trial_here = self.site_trial.is_some_and(|(_, site, v)| site == steer.site && Some(v) == steer.force);
        if trial_here && !steer.reached && (steer.turn == 0 || steer.once) {
            self.drop_site_trial(steer.turns);
            self.next = None;
            self.suspects = Default::default();
            return;
        }
        match outcome {
            Outcome::Rejected if steer.force.is_some() => {
                for (list, after) in [(&mut self.turn_closed, true), (&mut self.turn_before, false)] {
                    for key in closed(steer.site.1, after) {
                        list.retain(|k| *k != key);
                        list.push(key);
                    }
                }
            }
            Outcome::Ok if steer.reached && steer.force.is_some() => {
                // Got through: a container on trial there is kept.
                (self.turn_closed, self.turn_before) = Default::default();
                if let Some((key, _, _)) = self.site_trial.filter(|_| trial_here) {
                    self.site_trial = None;
                    let mut kept = std::mem::take(&mut self.site_extra);
                    kept.insert(0, key);
                    self.reopen(&kept);
                    self.resolve();
                }
            }
            _ => {}
        }
        let (suspects, failed, read) = std::mem::take(&mut self.suspects);
        let p = steer.site.0;
        let explored = self.shape != before.1;
        let again = Steer { reached: false, lost: false, ..steer };
        // A turn that turned the reads before the site and went elsewhere (or was refused
        // before it) is not a miss.
        let lost_turn = steer.force.is_some() && steer.turn > 0 && !steer.reached;
        let elsewhere = steer.lost || outcome == Outcome::Ok;
        let mut next = None;
        match outcome {
            // Turning the reads before the site lost the way (a tag leads there): from now on
            // only the reads after it turn, from the first turn they have not had (turns up
            // to this one took them in lockstep).
            // Refused before the site: the reads after it did not get this turn, so it runs
            // again with the reads before it on the route once the others are used up.
            _ if lost_turn && !elsewhere && steer.before && !steer.once && !steer.deaf => {
                self.refused_before = true;
                if !explored {
                    self.skipped.push(steer.turn);
                }
                next = steer.force.and_then(|v| self.next_turn(steer, v, explored));
            }
            _ if lost_turn && elsewhere && steer.before && !steer.once => {
                let (width, turns) = (steer.after, Self::turns(steer.after));
                let turn = steer.turn.min(width + 1);
                let again = Steer { before: false, width, turns, turn, ..again };
                next = steer.force.and_then(|v| self.next_turn(again, v, true));
            }
            _ if lost_turn => next = steer.force.and_then(|v| self.next_turn(steer, v, explored)),
            // The first run with a container on trial or just learned at the site got further than
            // the run that sized the turns (refused right at the site, before the reads after
            // it): the turns are sized again by this run's reads, as a fresh blame. Turns sized
            // by reads after the site keep their size.
            Outcome::Rejected
                if steer.reached
                    && (trial_here || steer.resize)
                    && steer.after == 0
                    && steer.turn == 0
                    && !steer.once
                    && steer.force.is_some_and(|v| self.widths(steer.site, v, fail, labels).1 > steer.after) =>
            {
                let v = steer.force.unwrap_or_default();
                next = self.blame(steer.site, v, fail, u32::from(!explored), again, labels);
            }
            Outcome::Rejected if steer.reached => {
                if let Some(v) = steer.force {
                    let routed = steer.turn == 0 || steer.once || !steer.before;
                    let deaf = steer.deaf || (routed && fail.is_some_and(|f| f <= steer.site.1 + 1));
                    // Refused with the reads before the site turned: maybe for those (see
                    // `Explorer::late`).
                    if !routed && !deaf && !explored {
                        self.late.push(steer.turn);
                    }
                    next = self.next_turn(Steer { deaf, ..steer }, v, explored);
                } else {
                    let blamed: Vec<(SiteKey, u32)> = untaken.into_iter().filter(|(k, _)| fail.is_none_or(|f| k.1 < f)).collect();
                    match blamed[..] {
                        [] => {}
                        // The window stays: one variant explains the refusal. This run was the
                        // first turn already when the variant was its site's.
                        [(key, v)] => {
                            (self.turn_closed, self.turn_before) = (closed(key.1, true), closed(key.1, false));
                            next = self.blame(key, v, fail, u32::from(key == steer.site && !explored), again, labels);
                        }
                        _ => {
                            let mid = blamed.len() / 2;
                            let half = blamed[mid].0.1.saturating_sub(steer.site.1).max(1);
                            // Nothing known yet (no window): the variant headed for, the
                            // likeliest culprit, is tried alone first.
                            let alone = self.window(p) == u32::MAX && blamed[0].0 == steer.site && half > 1;
                            let mid = if alone { 1 } else { mid };
                            self.set_window(p, if alone { half / 2 } else { half });
                            next = Some(Steer { until: blamed[mid].0.1, ..again });
                            self.suspects = (blamed[mid..].to_vec(), fail, labels.to_vec());
                        }
                    }
                }
            }
            Outcome::Ok if steer.reached && steer.force.is_none() => match suspects[..] {
                [] => self.set_window(p, self.window(p).saturating_mul(2)),
                // The picks before them got through: the refusal is among these (its turns
                // sized by the refused run's reads).
                [(key, v)] => {
                    (self.turn_closed, self.turn_before) = Default::default();
                    next = self.blame(key, v, failed, 0, Steer { from: steer.from, ..Steer::to(key, 0) }, &read);
                }
                _ => {
                    let mid = suspects.len() / 2;
                    next = Some(Steer { from: steer.from, until: suspects[mid].0.1, ..Steer::to(suspects[0].0, 0) });
                    self.suspects = (suspects[mid..].to_vec(), failed, read);
                }
            },
            _ => {}
        }
        if ((!steer.reached && !lost_turn) || (self.generation == before.0 && next.is_none()))
            && let Some(site) = self.sites.get_mut(&steer.from)
        {
            site.misses += 1;
        }
        // The runs narrowing the refusal down ended undecided: a container on trial at a site
        // is dropped.
        if next.is_none() && self.site_trial.is_some() {
            self.drop_site_trial(if trial_here { steer.turns } else { 0 });
        }
        self.next = next;
    }

    /// The window of value set `p` (see [`Explorer::window`]); sites have real value sets only.
    fn window(&self, p: u8) -> u32 {
        self.window.get(usize::from(p)).copied().unwrap_or(u32::MAX)
    }
    fn set_window(&mut self, p: u8, w: u32) {
        if let Some(x) = self.window.get_mut(usize::from(p)) {
            *x = w;
        }
    }

    /// Variant `v` at site `key` alone explains a refusal at the `fail`-th read of a run that
    /// read the enums `labels`: forced there from turn `turn` (see [`Explorer::turns`]), or,
    /// with no turns left, given up (see [`Explorer::give_up`]).
    fn blame(&mut self, key: SiteKey, v: u32, fail: Option<u32>, turn: u32, again: Steer, labels: &[usize]) -> Option<Steer> {
        let (width, after) = self.widths(key, v, fail, labels);
        let turns = Self::turns(width);
        // This run was the first turn (the route): refused at the site, the reads after it do
        // not matter.
        let deaf = turn == 1 && fail.is_some_and(|f| f <= key.1 + 1);
        (self.skipped, self.late, self.refused_before) = Default::default();
        let steer = Steer {
            site: key,
            force: Some(v),
            until: 0,
            turn,
            turns,
            width,
            before: true,
            after,
            once: false,
            deaf,
            resize: false,
            ..again
        };
        if turn < turns { Some(steer) } else { self.give_up(steer) }
    }

    /// Variant `v` forced at the site of `steer` was refused at its turn (or the turn went
    /// elsewhere): the next turn (the same when the run explored something new, `keep`), then
    /// the turns refused for the reads before the site again with those on the route (see
    /// [`Explorer::skipped`]; not once a run so was refused before any read after the site),
    /// then it is given up (see [`Explorer::give_up`]).
    fn next_turn(&mut self, steer: Steer, v: u32, keep: bool) -> Option<Steer> {
        let again = Steer { reached: false, lost: false, ..steer };
        if keep {
            return Some(again);
        }
        if !steer.once && steer.turn + 1 < steer.turns {
            return Some(Steer { turn: steer.turn + 1, ..again });
        }
        if !steer.deaf {
            // Not again while a container is on trial there: they ran without it.
            let trial = self.site_trial.is_some_and(|(_, site, x)| site == steer.site && x == v);
            if self.refused_before && self.skipped.is_empty() && !trial {
                self.skipped = std::mem::take(&mut self.late);
            }
            if !self.skipped.is_empty() {
                let turn = self.skipped.remove(0);
                return Some(Steer { turn, once: true, ..again });
            }
        }
        self.give_up(Steer { force: Some(v), ..steer })
    }
    /// The variant forced by `steer` was refused at every turn. When those runs closed a
    /// recursion after the site, the impl may need one of those containers to hold an element
    /// (a non-empty check on a path only that variant leads to): the last one to close there
    /// that is not learned yet, or is only on trial in some stream, is learned for good (see
    /// [`Explorer::learn`]; while a container is on trial at the site, on trial with it, see
    /// [`Explorer::site_extra`]), each value set's first read is taken again, and the turns
    /// start again (sized again, see [`Steer::resize`]), so each container is learned once.
    /// Else, when they closed one before the site (a check after it on a tree read earlier),
    /// the last of those not learned goes on trial there (see [`Explorer::site_trial`]; not for
    /// a variant failed at another site already) and the turns start again: it is kept once a
    /// run gets through there (the other streams are read again then, see
    /// [`Explorer::reopen`]), and dropped when the turns are used up again or the route no
    /// longer leads there (learning it moved the reads, see [`Explorer::trial_open`]).
    /// Otherwise the variant is failed there, and gets one turn at other sites from then on
    /// (when it had more than one there before any trial, see [`Explorer::trial_turns`]).
    fn give_up(&mut self, steer: Steer) -> Option<Steer> {
        // Not the container on trial here, nor one on trial with it: those are decided by the
        // trial (a container on trial at the site that closed after it under its own trial is
        // not learned for good by that).
        let learned = self.turn_closed.iter().rev().copied().find(|k| {
            !self.site_extra.contains(k)
                && !self.site_trial.is_some_and(|(t, _, _)| t == *k)
                && (!self.needs.contains(k) || self.on_trial(*k))
        });
        let before = std::mem::take(&mut self.turn_before);
        self.turn_closed.clear();
        (self.skipped, self.late, self.refused_before) = Default::default();
        let v = steer.force?;
        if learned.is_none() {
            if self.site_trial.is_some() {
                // Refused at every turn with the container on trial too: dropped, and the
                // variant failed there.
                self.drop_site_trial(steer.turns);
                return None;
            }
            // Once per variant and value set: failed at a site already, it is not tried again.
            let failing = self.failing.contains(&(steer.site.0, steer.site.2, v));
            if let Some(key) = before
                .iter()
                .rev()
                .copied()
                .find(|k| !failing && !self.needs.contains(k) && !self.site_tried.contains(&(steer.site, v, *k)))
            {
                // A check after the site on a recursion read before it (a tag that needs a
                // tree read earlier to hold elements): the last container to close before the
                // site that is not learned is tried there (see `Explorer::site_trial`). The
                // other streams are read again only if it is kept.
                self.site_tried.insert((steer.site, v, key));
                self.site_trial = Some((key, steer.site, v));
                self.trial_open = self.reach_open.as_ref().filter(|(k, _)| *k == steer.site).map(|(_, o)| o.clone());
                self.trial_turns = steer.turns;
                self.needs.insert(key);
                self.resolve();
                return Some(Steer { turn: 0, reached: false, lost: false, once: false, deaf: false, ..steer });
            }
        }
        if let Some(key) = learned {
            let again = Steer { turn: 0, reached: false, lost: false, once: false, deaf: false, resize: true, ..steer };
            match self.site_trial {
                // Learned for good: a trial of it at the site ends (else it would be learned
                // again at every give-up), and what was learned with it stays.
                Some((k, _, _)) if k == key => {
                    self.site_trial = None;
                    let extra = std::mem::take(&mut self.site_extra);
                    self.reopen(&extra);
                }
                // Closed after the site only in runs under a site trial (a tree read after it
                // because the trial made the one before it deep): on trial with it.
                Some(_) if !self.needs.contains(&key) => {
                    self.site_extra.push(key);
                    self.needs.insert(key);
                    self.resolve();
                    return Some(again);
                }
                _ => {}
            }
            // Learned for good: no stream drops it again.
            for x in std::iter::once(&mut self.main).chain(self.types.iter_mut().flat_map(|t| t.vars.iter_mut())) {
                x.trial.retain(|k| *k != key);
            }
            self.needs.insert(key);
            self.reopen(&[key]);
            self.resolve();
            // The main stream's runs under the other value sets read it closed: the first read of
            // each is taken again, so each is read with it.
            let firsts: Vec<SiteKey> = self.sites.keys().filter(|k| k.1 == 0 && **k != steer.site).copied().collect();
            for k in firsts {
                if let Some(site) = self.sites.get_mut(&k) {
                    site.retake = site.retake.or(&site.taken);
                    (site.taken, site.misses) = (Bits::default(), 0);
                    self.cursor.0 = self.cursor.0.min(k);
                }
            }
            self.generation += 1;
            return Some(again);
        }
        self.fail_at(steer.site, v);
        if steer.turns > 1 {
            self.failing.insert((steer.site.0, steer.site.2, v));
        }
        None
    }

    /// The container on trial at a site is dropped (what was read with it is forgotten, see
    /// [`Explorer::resolve`]) and the variant it was tried for is failed there; when it had
    /// `turns` > 1 there, it gets one turn at other sites from then on (as in
    /// [`Explorer::give_up`]).
    fn drop_site_trial(&mut self, turns: u32) {
        let Some((key, site, v)) = self.site_trial.take() else { return };
        // Turns sized again under the trial go with it.
        let turns = turns.min(self.trial_turns);
        for k in std::iter::once(key).chain(std::mem::take(&mut self.site_extra)) {
            self.needs.remove(&k);
        }
        self.resolve();
        self.fail_at(site, v);
        if turns > 1 {
            self.failing.insert((site.0, site.2, v));
        }
    }

    /// Whether container `key` is learned only while some stream (or a site) tries it (see
    /// [`Explorer::learn`]).
    fn on_trial(&self, key: (TypeId, Open)) -> bool {
        self.trials.contains(&key)
    }

    /// Variant `v` is not taken at site `key` (the main stream was refused after it there).
    fn fail_at(&mut self, key: SiteKey, v: u32) {
        if let Some(site) = self.sites.get_mut(&key)
            && site.failed.set(v)
        {
            self.generation += 1;
        }
    }

    /// Variant `v` of `label` changed (it had `kids` enums below): recount, and revive the dead
    /// when usable variants grew.
    fn refreshed(&mut self, label: usize, v: usize, kids: usize) {
        self.generation += 1;
        let Some(t) = self.types.get_mut(label) else { return };
        let before = t.usable;
        if t.refresh(v) || t.vars.get(v).is_some_and(|x| x.kids.len() + x.bare_kids.len() != kids) {
            self.shape += 1;
        }
        if t.usable > before {
            self.usable += t.usable - before;
            self.revive_dead();
        }
    }

    fn revive_dead(&mut self) {
        for (l, v) in std::mem::take(&mut self.dead) {
            if let Some(t) = self.types.get_mut(l)
                && let Some(x) = t.vars.get_mut(v as usize)
            {
                (x.fails, x.failed_at, x.epoch) = (0, usize::MAX, self.usable);
                if t.refresh(v as usize) {
                    self.shape += 1;
                }
            }
        }
    }

    /// After a run that changed nothing: retries the variants given up on, unless nothing became
    /// usable since the last time; `true` when there were any.
    fn revive(&mut self) -> bool {
        if self.dead.is_empty() || self.revived_at == Some(self.usable) {
            return false;
        }
        self.revived_at = Some(self.usable);
        self.revive_dead();
        self.generation += 1;
        true
    }

    /// The impl rejected variant index `v` of `label`.
    fn absent(&mut self, label: usize, v: u32) {
        let Some(t) = self.types.get_mut(label) else { return };
        let Some(x) = t.vars.get_mut(v as usize) else { return };
        if !x.absent {
            *x = Var {
                tried: true,
                absent: true,
                oks: ALL,
                records: vec!["absent;".into()],
                is_open: x.is_open,
                is_usable: x.is_usable,
                ..Var::default()
            };
            self.refreshed(label, v as usize, usize::MAX);
        }
    }
}

struct Heights {
    min: Option<u32>,
    /// Per variant: its height, and whether it is that low only when read bare.
    vars: Vec<Option<(u32, bool)>>,
    /// Usable variants from the lowest (by height, then index).
    order: Vec<u32>,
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

/// What raised the error unwinding now.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    /// The impl rejected a value.
    Value,
    /// The probe stopped the run: no usable variant, too deep, a request postcard refuses.
    Stop,
    /// The run read more than [`MAX_NODES`].
    Budget,
}

#[derive(Clone, Copy, Debug)]
struct Origin {
    /// The stream on top when the error was first seen.
    ctx: u32,
    kind: Kind,
    /// Enums the main stream had read by then.
    pick: u32,
}

/// What an open sequence, map or option is.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Open {
    Option,
    Seq,
    Map,
}

/// A stream being recorded: the main stream, or one variant's content.
struct Ctx {
    /// Unique within a run; the main stream is 0.
    id: u32,
    /// The enum type this is a variant of (`None` for the main stream).
    label: Option<usize>,
    variant: u32,
    /// Recorded as that variant's content (else only replayed to get past it).
    explore: bool,
    /// Value set, values handed out so far, varied values handed out so far.
    profile: u8,
    values: u32,
    counter: u32,
    buf: String,
    /// Labels of the enums met directly in this stream.
    kids: Vec<usize>,
    /// Sequences, maps and options open in this stream, by visitor type: one inside itself
    /// (same visitor, same kind) is recursion. Each says whether it opened again where it
    /// would have closed (see [`Probe::enter`]).
    open: Vec<((TypeId, Open), bool)>,
    /// The impl swallowed an error in this stream.
    tainted: bool,
    /// It read an enum (so a rejection may be the variant's doing).
    chose: bool,
    /// The (label, variant) each enum read in it took.
    picks: Vec<(usize, u32)>,
    /// Sequences and maps that closed a recursion empty in it or in a variant read in it (and
    /// options closed `^0`), in the order they last closed (see [`Explorer::learn`]).
    closed: Vec<(TypeId, Open)>,
    /// Containers only on trial that changed how this stream closed a container: what it read
    /// is held until they are decided (see [`Explorer::resolve`]).
    trialed: Vec<(TypeId, Open)>,
}

impl Ctx {
    fn new(id: u32, label: Option<usize>, pick: Pick) -> Self {
        Ctx {
            id,
            label,
            variant: pick.variant,
            explore: pick.explore,
            profile: pick.profile,
            values: 0,
            counter: 0,
            buf: String::new(),
            kids: Vec::new(),
            open: Vec::new(),
            tainted: false,
            chose: false,
            picks: Vec::new(),
            closed: Vec::new(),
            trialed: Vec::new(),
        }
    }
}

struct Probe<'x> {
    ex: &'x mut Explorer,
    nodes: usize,
    depth: usize,
    /// Streams being read, innermost last; the main stream is never popped.
    ctx: Vec<Ctx>,
    next_id: u32,
    /// The outermost value was read (`Some(true)`: to its end).
    root: Option<bool>,
    /// The failure unwinding now counted against an explored variant already.
    charged: bool,
    /// A depth or node budget cut this run.
    cut: bool,
    /// It overran [`MAX_NODES`].
    over: bool,
    /// The variant index just requested was rejected.
    absent: bool,
    /// Errors seen and not yet returned past the closest nesting level: one that returns `Ok`
    /// with errors left swallowed them.
    errs: u32,
    origin: Option<Origin>,
    /// The containers that closed a recursion this run, each with how many enum reads the main
    /// stream had made when it last closed (see [`Explorer::give_up`]).
    closed_at: Vec<((TypeId, Open), u32)>,
}

impl<'x> Probe<'x> {
    fn new(ex: &'x mut Explorer, profile: u8) -> Self {
        Probe {
            ex,
            nodes: 0,
            depth: 0,
            ctx: vec![Ctx::new(0, None, Pick { variant: 0, explore: false, profile })],
            next_id: 1,
            root: None,
            charged: false,
            cut: false,
            over: false,
            absent: false,
            errs: 0,
            origin: None,
            closed_at: Vec::new(),
        }
    }
}

impl Probe<'_> {
    fn top(&mut self) -> &mut Ctx {
        self.ctx.last_mut().expect("the main stream is never popped")
    }
    fn fail(&mut self, kind: Kind) -> Stop {
        self.errs = self.errs.saturating_add(1);
        if self.origin.is_none() {
            let ctx = self.top().id;
            let pick = self.ctx[0].picks.len() as u32;
            self.origin = Some(Origin { ctx, kind, pick });
        }
        Stop
    }
    fn stop<R>(&mut self) -> Result<R, Stop> {
        Err(self.fail(Kind::Stop))
    }
    fn cut<R>(&mut self) -> Result<R, Stop> {
        self.cut = true;
        self.stop()
    }
    /// Notes an error the impl returned.
    fn seen<R>(&mut self, r: Result<R, Stop>) -> Result<R, Stop> {
        if r.is_err() {
            self.fail(Kind::Value);
        }
        r
    }
    fn rec(&mut self, f: impl FnOnce(&mut String)) -> Result<(), Stop> {
        if self.ex.total + self.nodes >= self.ex.max_total_nodes {
            return self.cut();
        }
        if self.nodes >= MAX_NODES {
            (self.cut, self.over) = (true, true);
            return Err(self.fail(Kind::Budget));
        }
        self.nodes += 1;
        let c = self.top();
        f(&mut c.buf);
        c.buf.push(';');
        Ok(())
    }
    fn tag(&mut self, tag: &str) -> Result<(), Stop> {
        self.rec(|b| b.push_str(tag))
    }
    fn deep(&self) -> bool {
        self.depth >= MAX_DEPTH
    }
    /// Records a tuple of `len` elements (fewer than [`OPEN_TUPLE`]).
    fn tuple(&mut self, len: usize) -> Result<(), Stop> {
        self.rec(|b| {
            let _ = write!(b, "tuple{len}");
        })
    }
    /// A tuple of `u32::MAX` or more elements (`usize::MAX`: "as many as the impl reads", which
    /// postcard does not write): recorded as `tuple*`, the same on 32- and 64-bit targets, and
    /// read like a sequence (`nest`: one level deeper, unless a variant's content).
    fn open_tuple<'de, V: Visitor<'de>>(&mut self, v: V, nest: bool) -> Result<V::Value, Stop> {
        self.tag("tuple*")?;
        if !self.enter::<V>(Open::Seq)? {
            let r = v.visit_seq(Elems::new(self, 0, false));
            return self.closed::<V, _>(Open::Seq, r);
        }
        let n = self.len();
        let r = if nest {
            self.nest(|p| {
                let r = v.visit_seq(Elems::new(&mut *p, n, true));
                p.seen(r)
            })
        } else {
            let r = v.visit_seq(Elems::new(&mut *self, n, true));
            self.seen(r)
        };
        self.leave();
        r
    }
    /// The end of a sequence or map (`kind`) read by `V` that closed a recursion (read empty).
    fn closed<V, R>(&mut self, kind: Open, r: Result<R, Stop>) -> Result<R, Stop> {
        self.shut((typeid::of::<V>(), kind));
        self.seen(r)
    }
    /// Container `key` closed a recursion: noted in the stream being read (last closed last)
    /// and with where the main stream was.
    fn shut(&mut self, key: (TypeId, Open)) {
        let c = self.top();
        c.closed.retain(|k| *k != key);
        c.closed.push(key);
        let at = self.ctx[0].picks.len() as u32;
        self.closed_at.retain(|(k, _)| *k != key);
        self.closed_at.push((key, at));
    }
    /// Runs `f` one level deeper. The outermost value is never handed back (the probe reports an
    /// error once it has been read), so a custom `Deserialize` impl stops right after reading its
    /// data instead of acting on probe values (logging, rebuilding caches...).
    fn nest<R>(&mut self, f: impl FnOnce(&mut Self) -> Result<R, Stop>) -> Result<R, Stop> {
        let outer = self.depth == 0;
        let e0 = self.errs;
        self.depth += 1;
        let r = f(self);
        self.depth -= 1;
        if r.is_ok() && self.errs != e0 {
            // The impl swallowed an error: what it read since is not what a positional format
            // would read. The stream on top did it; the next error is attributed afresh.
            self.errs = e0;
            self.origin = None;
            self.charged = false;
            self.top().tainted = true;
        }
        if outer {
            self.root = Some(r.is_ok());
            r.and(Err(Stop))
        } else {
            r
        }
    }
    /// Opens a sequence, map or option (`kind`) read by visitor `V`: `false` when it closes a
    /// recursion in this stream (recorded as `^k`, `k` the levels up to the closest open one of
    /// the same visitor and kind, and read empty or `None`). Such a container closes at its
    /// second occurrence inside itself. One the impl seems to refuse to read empty there (see
    /// [`Explorer::needs`]) opens again instead, once, when a way out opened since the first
    /// (an option, or a sequence or map that may be empty). Below it, every way out met for
    /// the first time and not learned closes too (`^0`): its contents were read where the
    /// container first opened, and the recursion ends at the first one. An option closed so is
    /// noted like a sequence closing a recursion (the impl may need it `Some`). When a
    /// container only on trial changed this, the stream notes it (see [`Ctx::trialed`]).
    fn enter<V>(&mut self, kind: Open) -> Result<bool, Stop> {
        let key = (typeid::of::<V>(), kind);
        let open = &self.ctx.last().expect("the main stream is never popped").open;
        let (needs, trials) = (&self.ex.needs, &self.ex.trials);
        let (close, again) = closing(open, key, |o| needs.contains(o));
        let trialed: Vec<(TypeId, Open)> =
            if !trials.is_empty() && closing(open, key, |o| needs.contains(o) && !trials.contains(o)) != (close, again) {
                trials.iter().filter(|t| **t == key || open.iter().any(|(o, _)| o == *t)).copied().collect()
            } else {
                Vec::new()
            };
        let c = self.top();
        for t in trialed {
            if !c.trialed.contains(&t) {
                c.trialed.push(t);
            }
        }
        if close == Some(0) && kind == Open::Option {
            self.shut(key);
        }
        if let Some(k) = close {
            // `^k`: the same container as the one open `k` levels up, read from there on
            // (so two recursions that go back to different places do not read the same).
            return self
                .rec(|b| {
                    let _ = write!(b, "^{k}");
                })
                .map(|()| false);
        }
        if self.deep() {
            return self.cut();
        }
        self.top().open.push((key, again));
        Ok(true)
    }
    fn leave(&mut self) {
        self.top().open.pop();
    }
    /// Keeps the record of the element that started at `start` only while the elements differ:
    /// a sequence whose elements all read the same keeps one.
    fn collapse(&mut self, start: usize, seen: &mut Collapse) {
        let c = self.top();
        let Some(rec) = c.buf.get(start..) else { return };
        match &seen.first {
            _ if seen.mixed => {}
            None => seen.first = Some(rec.to_owned()),
            Some(first) if first == rec => {
                c.buf.truncate(start);
                seen.dropped += 1;
            }
            Some(first) => {
                // The first to differ: the ones dropped as copies of the first come back.
                let rest = c.buf.split_off(start);
                for _ in 0..seen.dropped {
                    c.buf.push_str(first);
                }
                c.buf.push_str(&rest);
                seen.mixed = true;
            }
        }
    }

    // Probe values of the current stream's value set.
    fn int(&mut self, bits: u32) -> u32 {
        let c = self.top();
        c.values += 1;
        match c.profile {
            1 => {
                c.counter = c.counter.wrapping_add(1);
                1 + c.counter % 3
            }
            2 => 0,
            3 => match bits {
                8 => 48,
                16 => 4800,
                _ => 48000,
            },
            _ => 1,
        }
    }
    /// Varied and large floats rise in steps of growing size: points made of them span an area,
    /// `[min, max]` pairs are ordered.
    fn float(&mut self) -> f32 {
        let c = self.top();
        c.values += 1;
        let k = c.counter % 16 + 1;
        match c.profile {
            1 => {
                c.counter = c.counter.wrapping_add(1);
                (k * k) as f32 / 256.0
            }
            2 => 0.0,
            3 => {
                c.counter = c.counter.wrapping_add(1);
                45.0 + (k * k) as f32 / 16.0
            }
            _ => 1.0,
        }
    }
    fn flag(&mut self) -> bool {
        let c = self.top();
        c.values += 1;
        c.profile % 2 == 1
    }
    fn text(&mut self) -> &'static str {
        let c = self.top();
        c.values += 1;
        ["a", "b", "", "a:/b.c"][usize::from(c.profile % PROFILES)]
    }
    fn blob(&mut self) -> &'static [u8] {
        let c = self.top();
        c.values += 1;
        [&[1][..], &[1, 2, 3], &[], &[48, 48, 48, 48]][usize::from(c.profile % PROFILES)]
    }
    /// Elements per sequence or map (none under [`BARE`]).
    fn len(&mut self) -> usize {
        let c = self.top();
        c.values += 1;
        if c.profile >= PROFILES { 0 } else { [1, 3, 1, 4][usize::from(c.profile)] }
    }
}

macro_rules! prim {
    ($($method:ident $tag:literal $visit:ident |$p:ident| $val:expr;)*) => {$(
        fn $method<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Stop> {
            self.tag($tag)?;
            let $p = &mut *self;
            let val = $val;
            let r = v.$visit(val);
            self.seen(r)
        }
    )*};
}

impl<'de> Deserializer<'de> for &mut Probe<'_> {
    type Error = Stop;
    fn is_human_readable(&self) -> bool {
        false
    }
    fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Stop> {
        self.tag("any")?;
        self.stop()
    }
    fn deserialize_identifier<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Stop> {
        self.tag("ident")?;
        self.stop()
    }
    fn deserialize_ignored_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Stop> {
        self.tag("ignored")?;
        self.stop()
    }
    prim! {
        deserialize_bool "bool" visit_bool |p| p.flag();
        deserialize_i8 "i8" visit_i8 |p| p.int(8) as i8;
        deserialize_i16 "i16" visit_i16 |p| p.int(16) as i16;
        deserialize_i32 "i32" visit_i32 |p| p.int(32) as i32;
        deserialize_i64 "i64" visit_i64 |p| i64::from(p.int(64));
        deserialize_i128 "i128" visit_i128 |p| i128::from(p.int(128));
        deserialize_u8 "u8" visit_u8 |p| p.int(8) as u8;
        deserialize_u16 "u16" visit_u16 |p| p.int(16) as u16;
        deserialize_u32 "u32" visit_u32 |p| p.int(32);
        deserialize_u64 "u64" visit_u64 |p| u64::from(p.int(64));
        deserialize_u128 "u128" visit_u128 |p| u128::from(p.int(128));
        deserialize_f32 "f32" visit_f32 |p| p.float();
        deserialize_f64 "f64" visit_f64 |p| f64::from(p.float());
        deserialize_char "char" visit_char |_p| 'a';
        deserialize_str "str" visit_str |p| p.text();
        deserialize_string "str" visit_str |p| p.text();
        deserialize_bytes "bytes" visit_bytes |p| p.blob();
        deserialize_byte_buf "bytes" visit_bytes |p| p.blob();
    }
    fn deserialize_unit<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Stop> {
        self.tag("unit")?;
        let r = v.visit_unit();
        self.seen(r)
    }
    fn deserialize_unit_struct<V: Visitor<'de>>(self, _: &'static str, v: V) -> Result<V::Value, Stop> {
        self.deserialize_unit(v)
    }
    fn deserialize_option<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Stop> {
        self.tag("option")?;
        if self.top().profile >= PROFILES || !self.enter::<V>(Open::Option)? {
            let r = v.visit_none();
            return self.seen(r);
        }
        let r = self.nest(|p| {
            let r = v.visit_some(&mut *p);
            p.seen(r)
        });
        self.leave();
        r
    }
    /// postcard writes nothing for a newtype: not recorded.
    fn deserialize_newtype_struct<V: Visitor<'de>>(self, _: &'static str, v: V) -> Result<V::Value, Stop> {
        if self.deep() {
            return self.cut();
        }
        self.nest(|p| {
            let r = v.visit_newtype_struct(&mut *p);
            p.seen(r)
        })
    }
    fn deserialize_seq<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Stop> {
        self.tag("seq")?;
        if !self.enter::<V>(Open::Seq)? {
            let r = v.visit_seq(Elems::new(self, 0, false));
            return self.closed::<V, _>(Open::Seq, r);
        }
        let n = self.len();
        let r = self.nest(|p| {
            let r = v.visit_seq(Elems::new(&mut *p, n, true));
            p.seen(r)
        });
        self.leave();
        r
    }
    fn deserialize_tuple<V: Visitor<'de>>(self, len: usize, v: V) -> Result<V::Value, Stop> {
        if len >= OPEN_TUPLE {
            return self.open_tuple(v, true);
        }
        self.tuple(len)?;
        if self.deep() {
            return self.cut();
        }
        self.nest(|p| {
            let r = v.visit_seq(Elems::new(&mut *p, len, false));
            p.seen(r)
        })
    }
    fn deserialize_tuple_struct<V: Visitor<'de>>(self, _: &'static str, len: usize, v: V) -> Result<V::Value, Stop> {
        self.deserialize_tuple(len, v)
    }
    fn deserialize_map<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Stop> {
        self.tag("map")?;
        if !self.enter::<V>(Open::Map)? {
            let r = v.visit_map(Entries::new(self, 0));
            return self.closed::<V, _>(Open::Map, r);
        }
        let n = self.len();
        let r = self.nest(|p| {
            let r = v.visit_map(Entries::new(&mut *p, n));
            p.seen(r)
        });
        self.leave();
        r
    }
    fn deserialize_struct<V: Visitor<'de>>(self, _: &'static str, fields: &'static [&'static str], v: V) -> Result<V::Value, Stop> {
        self.rec(|b| struct_tag(b, fields))?;
        if self.deep() {
            return self.cut();
        }
        self.nest(|p| {
            let r = v.visit_seq(Elems::new(&mut *p, fields.len(), false));
            p.seen(r)
        })
    }
    fn deserialize_enum<V: Visitor<'de>>(self, name: &'static str, variants: &'static [&'static str], v: V) -> Result<V::Value, Stop> {
        let label = self.ex.label((typeid::of::<V>(), name, variants));
        self.rec(|b| {
            let _ = write!(b, "@{label}");
        })?;
        self.top().kids.push(label);
        if self.deep() {
            return self.cut();
        }
        let depth = self.depth;
        self.ex.met(label, depth);
        self.top().chose = true;
        let Some(pick) = self.ex.choose(label, &self.ctx, depth) else { return self.stop() };
        self.top().picks.push((label, pick.variant));
        let id = self.next_id;
        self.next_id += 1;
        self.ctx.push(Ctx::new(id, Some(label), pick));
        let mut ok = false;
        let r = self.nest(|p| {
            let r = v.visit_enum(Variant { p: &mut *p, variant: pick.variant });
            let r = p.seen(r);
            ok = r.is_ok();
            r
        });
        let c = self.ctx.pop().expect("pushed above");
        for &key in &c.closed {
            let up = &mut self.top().closed;
            up.retain(|k| *k != key);
            up.push(key);
        }
        if std::mem::take(&mut self.absent) {
            self.ex.absent(label, pick.variant);
            self.charged = true;
        } else if c.explore {
            let outcome = if ok {
                if c.tainted { Outcome::Rejected } else { Outcome::Ok }
            } else if self.charged {
                Outcome::Failed
            } else {
                self.charged = true;
                match self.origin {
                    Some(o) if o.kind == Kind::Stop || (o.kind == Kind::Value && o.ctx != id) => Outcome::Charged,
                    _ => Outcome::Rejected,
                }
            };
            let refused = outcome == Outcome::Rejected && self.origin.is_some_and(|o| o.kind == Kind::Value);
            self.ex.finish(label, pick.variant, c, outcome, depth, refused);
        } else if c.tainted {
            // A replayed variant swallowed an error: the stream reading it did.
            self.top().tainted = true;
        } else if ok && pick.profile < PROFILES {
            self.ex.replayed(label, pick.variant, c);
        }
        r
    }
}

/// How container `key` opens in a stream with `open` open, given the containers learned
/// (`needs`, see [`Probe::enter`]): `^k` (`Some(k)`) or open, and whether it opens again where it
/// would have closed.
fn closing(open: &[((TypeId, Open), bool)], key: (TypeId, Open), needs: impl Fn(&(TypeId, Open)) -> bool) -> (Option<usize>, bool) {
    let way_out = |o: &(TypeId, Open)| o.1 == Open::Option || !needs(o);
    let mut same = open.iter().enumerate().filter(|(_, (o, _))| *o == key).map(|(i, _)| i);
    let (first, nearest) = (same.next(), same.next_back());
    match (first, nearest) {
        (None, _) => (open.iter().any(|(_, again)| *again) && !needs(&key)).then_some(0),
        (Some(first), None) if needs(&key) && open[first + 1..].iter().any(|(o, _)| way_out(o)) => None,
        (Some(first), nearest) => Some(open.len() - nearest.unwrap_or(first)),
    }
    .map_or((None, first.is_some()), |k| (Some(k), false))
}

fn struct_tag(b: &mut String, fields: &[&str]) {
    b.push_str("struct{");
    for (i, f) in fields.iter().enumerate() {
        if i > 0 {
            b.push(',');
        }
        esc(b, f);
    }
    b.push('}');
}

/// Element records of a sequence or map seen so far (see [`Probe::collapse`]).
#[derive(Default)]
struct Collapse {
    first: Option<String>,
    /// Copies of the first dropped while all were the same.
    dropped: usize,
    /// Some element differed: all are kept.
    mixed: bool,
}

/// Elements of a tuple, struct or sequence; a sequence (`collapse`) whose elements all read the
/// same keeps one element record.
struct Elems<'a, 'x> {
    p: &'a mut Probe<'x>,
    left: usize,
    collapse: bool,
    seen: Collapse,
}
impl<'a, 'x> Elems<'a, 'x> {
    fn new(p: &'a mut Probe<'x>, left: usize, collapse: bool) -> Self {
        Elems { p, left, collapse, seen: Collapse::default() }
    }
}
impl<'de> SeqAccess<'de> for Elems<'_, '_> {
    type Error = Stop;
    fn next_element_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>, Stop> {
        if self.left == 0 {
            return Ok(None);
        }
        self.left -= 1;
        let start = self.p.top().buf.len();
        let r = seed.deserialize(&mut *self.p);
        let v = self.p.seen(r)?;
        if self.collapse {
            self.p.collapse(start, &mut self.seen);
        }
        Ok(Some(v))
    }
    fn size_hint(&self) -> Option<usize> {
        Some(self.left)
    }
}

/// Entries of a map; a map whose entries all read the same keeps one entry record.
struct Entries<'a, 'x> {
    p: &'a mut Probe<'x>,
    left: usize,
    start: usize,
    seen: Collapse,
}
impl<'a, 'x> Entries<'a, 'x> {
    fn new(p: &'a mut Probe<'x>, left: usize) -> Self {
        Entries { p, left, start: 0, seen: Collapse::default() }
    }
}
impl<'de> MapAccess<'de> for Entries<'_, '_> {
    type Error = Stop;
    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>, Stop> {
        if self.left == 0 {
            return Ok(None);
        }
        // An entry counts at its key, as in postcard: an impl that skips a key it refuses
        // still runs out of entries.
        self.left -= 1;
        self.start = self.p.top().buf.len();
        let r = seed.deserialize(&mut *self.p);
        self.p.seen(r).map(Some)
    }
    fn next_value_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<T::Value, Stop> {
        let r = seed.deserialize(&mut *self.p);
        let v = self.p.seen(r)?;
        self.p.collapse(self.start, &mut self.seen);
        Ok(v)
    }
    fn size_hint(&self) -> Option<usize> {
        Some(self.left)
    }
}

/// The variant this run takes (see [`Explorer::choose`]).
struct Variant<'a, 'x> {
    p: &'a mut Probe<'x>,
    variant: u32,
}
impl<'de, 'a, 'x> EnumAccess<'de> for Variant<'a, 'x> {
    type Error = Stop;
    type Variant = Variant<'a, 'x>;
    fn variant_seed<S: DeserializeSeed<'de>>(self, seed: S) -> Result<(S::Value, Self), Stop> {
        match seed.deserialize(IntoDeserializer::<Stop>::into_deserializer(self.variant)) {
            Ok(v) => Ok((v, self)),
            Err(_) => {
                self.p.absent = true;
                Err(self.p.fail(Kind::Stop))
            }
        }
    }
}
impl<'de> VariantAccess<'de> for Variant<'_, '_> {
    type Error = Stop;
    fn unit_variant(self) -> Result<(), Stop> {
        Ok(())
    }
    fn newtype_variant_seed<S: DeserializeSeed<'de>>(self, seed: S) -> Result<S::Value, Stop> {
        let r = seed.deserialize(&mut *self.p);
        self.p.seen(r)
    }
    fn tuple_variant<V: Visitor<'de>>(self, len: usize, v: V) -> Result<V::Value, Stop> {
        if len >= OPEN_TUPLE {
            return self.p.open_tuple(v, false);
        }
        self.p.tuple(len)?;
        let r = v.visit_seq(Elems::new(&mut *self.p, len, false));
        self.p.seen(r)
    }
    fn struct_variant<V: Visitor<'de>>(self, fields: &'static [&'static str], v: V) -> Result<V::Value, Stop> {
        self.p.rec(|b| struct_tag(b, fields))?;
        let r = v.visit_seq(Elems::new(&mut *self.p, fields.len(), false));
        self.p.seen(r)
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_DEPTH, report, trace, trace_within};
    use crate::Entity;
    use serde::{Deserialize, Deserializer, de::Error as _};

    /// The trace of `T`, which must be complete.
    fn complete<T: for<'de> Deserialize<'de>>() -> String {
        let r = report::<T>();
        assert!(r.complete, "incomplete trace: {}", r.text);
        r.text
    }

    /// A hand-written `Deserialize` for the unit struct `$t`: `$call` with a visitor whose
    /// `visit_seq` runs `$body` on the sequence `$s`.
    macro_rules! seq_impl {
        ($t:ident, $call:ident ($($arg:expr),*), |$s:ident| $body:block) => {
            impl<'de> Deserialize<'de> for $t {
                fn deserialize<De: Deserializer<'de>>(d: De) -> Result<Self, De::Error> {
                    struct Vis;
                    impl<'de> serde::de::Visitor<'de> for Vis {
                        type Value = $t;
                        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                            f.write_str(stringify!($t))
                        }
                        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut $s: A) -> Result<$t, A::Error> {
                            $body
                            Ok($t)
                        }
                    }
                    d.$call($($arg,)* Vis)
                }
            }
        };
    }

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
    /// Uninhabited: no value of it can be read to its end.
    #[derive(Deserialize)]
    #[allow(dead_code)]
    enum Endless {
        More(Box<Endless>),
    }
    #[derive(Deserialize)]
    #[allow(dead_code)]
    enum Kind {
        A,
        B(Entity),
        C(String),
    }
    #[derive(Deserialize)]
    #[allow(dead_code)]
    enum Shape {
        Ball(f32),
        Cuboid { hx: f32, hy: f32 },
        Poly(Vec<[f32; 2]>),
        Inner(Option<Kind>),
    }
    #[derive(Deserialize)]
    #[allow(dead_code)]
    struct Collider {
        shape: Shape,
        tag: Kind,
        n: u32,
    }
    #[derive(Deserialize)]
    #[allow(dead_code)]
    struct D<T> {
        d: T,
    }

    // Validators like the engine's: they reject the probe's first values.
    fn positive<'de, De: Deserializer<'de>>(d: De) -> Result<f32, De::Error> {
        let v = f32::deserialize(d)?;
        if v > 0.0 { Ok(v) } else { Err(De::Error::custom("expected > 0")) }
    }
    /// At least three points spanning an area.
    fn polygon<'de, De: Deserializer<'de>>(d: De) -> Result<Vec<[f32; 2]>, De::Error> {
        let p = Vec::<[f32; 2]>::deserialize(d)?;
        let area = |a: [f32; 2], b: [f32; 2], c: [f32; 2]| ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs();
        if p.len() >= 3 && p.windows(3).any(|w| area(w[0], w[1], w[2]) > 0.0) { Ok(p) } else { Err(De::Error::custom("polygon")) }
    }
    fn ordered<'de, De: Deserializer<'de>>(d: De) -> Result<Option<[f32; 2]>, De::Error> {
        match Option::<[f32; 2]>::deserialize(d)? {
            Some([lo, hi]) if lo > hi => Err(De::Error::custom("min > max")),
            v => Ok(v),
        }
    }

    /// `enum E { R0(Box<A>, Box<B>), R1(Box<C>, Meta), R2(Box<E>) }` for each `E A B C;`.
    macro_rules! ring { ($($e:ident $a:ident $b:ident $c:ident;)*) => {$(
        #[derive(Deserialize)]
        pub enum $e { R0(Box<$a>, Box<$b>), R1(Box<$c>, Meta), R2(Box<$e>) }
    )*} }
    /// One enum per name with the given unit variants and a last `Payload(Meta)`.
    macro_rules! leaves {
        ($($c:ident)*; $vs:tt) => { $( leaves!(@one $c $vs); )* };
        (@one $c:ident ($($v:ident)*)) => {
            #[derive(Deserialize)]
            pub enum $c { $($v,)* Payload(Meta) }
        };
    }

    /// The same family of types twice, differing only in `Meta`'s field order (a layout change
    /// postcard would misread silently and the schema does not see: its properties are sorted).
    macro_rules! family {
        ($m:ident, $($meta:tt)*) => {
            #[allow(dead_code)]
            mod $m {
                use super::{D, Deserialize, Entity};
                use std::collections::BTreeMap;
                #[derive(Deserialize)]
                pub struct Meta { $($meta)* }
                /// Recursive variants first, two children: the first run cannot finish `Add`
                /// by taking variant 0 everywhere.
                #[derive(Deserialize)]
                pub enum Expr { Add(Box<Expr>, Box<Expr>, Meta), Mul(Box<Expr>, Box<Expr>, Meta), Num(f32) }
                #[derive(Deserialize)]
                pub enum List { Cons(u8, Box<List>), Nil }
                #[derive(Deserialize)]
                pub enum Wire { Off, Gate(List, List, Meta) }
                /// A recursive first variant whose content can finish, inside a struct.
                #[derive(Deserialize)]
                pub enum Shape { Compound(Vec<([f32; 3], Shape)>), Ball(f32) }
                #[derive(Deserialize)]
                pub enum Kind { K0, K1(f32), K2(u8), K3(String), K4(Meta) }
                #[derive(Deserialize)]
                pub struct Body { pub shape: Shape, pub kind: Kind }
                /// Different enums with the same variant names, three deep.
                #[derive(Deserialize)]
                pub enum Power { Off, On(Mode) }
                #[derive(Deserialize)]
                pub enum Mode { Off, On(Level) }
                #[derive(Deserialize)]
                pub enum Level { Off, On(Meta) }
                pub type Nested = Result<Result<Result<Meta, ()>, ()>, ()>;
                /// A wide enum whose variants share nested enums.
                #[derive(Deserialize)]
                pub enum Reg { R0, R1, R2, R3, R4, R5, R6, R7, R8, R9, R10, R11, R12, R13, R14, R15 }
                #[derive(Deserialize)]
                pub enum Operand { Reg(Reg), Imm(i32), Mem(Reg, i16) }
                #[derive(Deserialize)]
                pub enum Trap { Halt, Fault(Meta) }
                #[derive(Deserialize)]
                pub enum Instr {
                    I00(Reg, Operand), I01(Reg, Operand), I02(Reg, Operand), I03(Reg, Operand), I04(Reg, Operand),
                    I05(Reg, Operand), I06(Reg, Operand), I07(Reg, Operand), I08(Reg, Operand), I09(Reg, Operand),
                    I10(Reg, Operand), I11(Reg, Operand), I12(Reg, Operand), I13(Reg, Operand), I14(Reg, Operand),
                    I15(Reg, Operand), I16(Reg, Operand), I17(Reg, Operand), I18(Reg, Operand), I19(Reg, Operand),
                    I20(Reg, Operand), I21(Reg, Operand), I22(Reg, Operand), I23(Reg, Operand), I24(Reg, Operand),
                    I25(Reg, Operand), I26(Reg, Operand), I27(Reg, Operand), I28(Reg, Operand), I29(Reg, Operand),
                    I30(Reg, Operand), I31(Reg, Operand), I32(Reg, Operand), I33(Reg, Operand), I34(Reg, Operand),
                    I35(Reg, Operand), I36(Reg, Operand), I37(Reg, Operand), I38(Reg, Operand), I39(Reg, Operand),
                    Nop, Trap(Trap),
                }
                #[derive(Deserialize)]
                pub struct Program { pub code: Vec<Instr> }
                /// A script AST: `Meta` after two statement lists, statements inside expressions.
                #[derive(Deserialize)]
                pub enum Stmt { Let(String, Ast, Meta), If(Ast, Vec<Stmt>, Vec<Stmt>, Meta), While(Ast, Vec<Stmt>), Eval(Ast) }
                #[derive(Deserialize)]
                pub enum Ast { Bin(Box<Ast>, Op, Box<Ast>), Call(String, Vec<Ast>), Block(Vec<Stmt>, Box<Ast>), Lit(f32), Var(String) }
                #[derive(Deserialize)]
                pub enum Op { Add, Sub, Mul, Div }
                #[derive(Deserialize)]
                pub struct Script { pub body: Vec<Stmt> }
                /// Many recursive variants before the leaf, and a second enum reached only deep inside.
                #[derive(Deserialize)]
                pub enum Calc {
                    Add(Box<Calc>, Box<Calc>), Sub(Box<Calc>, Box<Calc>), Mul(Box<Calc>, Box<Calc>), Div(Box<Calc>, Box<Calc>),
                    Min(Box<Calc>, Box<Calc>), Max(Box<Calc>, Box<Calc>), Pow(Box<Calc>, Box<Calc>), Atan2(Box<Calc>, Box<Calc>),
                    Neg(Box<Calc>), Abs(Box<Calc>), Call { f: Func, args: Vec<Calc> }, If(Box<Cond>, Box<Calc>, Box<Calc>), Lit(f32),
                }
                #[derive(Deserialize)]
                pub enum Cond { And(Box<Cond>, Box<Cond>, Meta), Or(Box<Cond>, Box<Cond>), Not(Box<Cond>), Lt(Calc, Calc), Const(bool) }
                #[derive(Deserialize)]
                pub enum Func { Sin, Cos, User(Box<Calc>) }
                // Eight mutually recursive enums; only the last one has a leaf.
                ring!(E0 E1 E2 E3; E1 E2 E3 E4; E2 E3 E4 E5; E3 E4 E5 E6; E4 E5 E6 E7; E5 E6 E7 E0; E6 E7 E0 E1;);
                #[derive(Deserialize)]
                pub enum E7 { R0(Box<E0>, Box<E1>), R1(Box<E7>, Box<E7>), Done(u8, Meta) }
                /// Validators that reject zeros, a polygon that needs three points spanning an area.
                #[derive(Deserialize)]
                pub struct Gear {
                    #[serde(deserialize_with = "super::positive")]
                    pub radius: f32,
                    pub teeth: std::num::NonZeroU16,
                    #[serde(deserialize_with = "super::polygon")]
                    pub outline: Vec<[f32; 2]>,
                    #[serde(deserialize_with = "super::ordered")]
                    pub limits: Option<[f32; 2]>,
                    pub meta: Meta,
                }
                #[derive(Deserialize)]
                pub enum Part { Point, Gear(Gear), Wheel { #[serde(deserialize_with = "super::positive")] radius: f32, meta: Meta } }
                /// Fourteen levels of plain nesting, no recursion.
                #[derive(Deserialize)]
                pub struct Scene { pub layers: Vec<Layer> }
                #[derive(Deserialize)]
                pub struct Layer { pub objects: BTreeMap<u32, Object> }
                #[derive(Deserialize)]
                pub struct Object { pub parts: Vec<(Entity, Piece)> }
                #[derive(Deserialize)]
                pub struct Piece { pub state: Option<Box<State>> }
                #[derive(Deserialize)]
                pub struct State { pub keys: Vec<Key> }
                #[derive(Deserialize)]
                pub struct Key { pub curve: Vec<Meta> }
                /// Recursion through a sequence, an option and a map.
                #[derive(Deserialize)]
                pub struct Node { pub kids: Vec<Node>, pub next: Option<Box<Node>>, pub named: BTreeMap<u8, Node>, pub meta: Meta }
                /// An enum met shallow first, then deep, where its content holds a sequence.
                #[derive(Deserialize)]
                pub enum Toggle { Off, On(Vec<Meta>) }
                #[derive(Deserialize)]
                pub struct ShallowDeep { pub shallow: Toggle, pub deep: D<D<D<D<D<D<D<D<D<D<Toggle>>>>>>>>>> }
                /// Big fixed arrays before the field that matters.
                #[derive(Deserialize)]
                pub struct Chunk { pub height: [[u8; 32]; 32], pub material: [[u8; 32]; 32], pub light: [[u8; 32]; 32], pub flags: [[u8; 32]; 32], pub meta: Meta }
                #[derive(Deserialize)]
                pub enum TileKind { Air, Dirt, Stone, Water }
                #[derive(Deserialize)]
                pub struct Tile { pub kind: TileKind, pub h: u8 }
                #[derive(Deserialize)]
                pub struct Tiles { pub tiles: [[Tile; 32]; 32], pub meta: Meta }
                // About 1100 leaf variants in two levels (one per run), the payload last.
                leaves!(C00 C01 C02 C03 C04 C05 C06 C07 C08 C09 C10 C11 C12 C13 C14 C15 C16 C17 C18 C19 C20 C21 C22 C23 C24 C25 C26 C27 C28 C29 C30 C31 C32;
                    (V00 V01 V02 V03 V04 V05 V06 V07 V08 V09 V10 V11 V12 V13 V14 V15 V16 V17 V18 V19 V20 V21 V22 V23 V24 V25 V26 V27 V28 V29 V30 V31));
                #[derive(Deserialize)]
                pub enum Cmd {
                    K00(C00), K01(C01), K02(C02), K03(C03), K04(C04), K05(C05), K06(C06), K07(C07), K08(C08), K09(C09), K10(C10),
                    K11(C11), K12(C12), K13(C13), K14(C14), K15(C15), K16(C16), K17(C17), K18(C18), K19(C19), K20(C20), K21(C21),
                    K22(C22), K23(C23), K24(C24), K25(C25), K26(C26), K27(C27), K28(C28), K29(C29), K30(C30), K31(C31), K32(C32),
                }
                #[derive(Deserialize)]
                pub struct Queue { pub cmds: Vec<Cmd> }
            }
        };
    }
    family!(xy, w: f32, tag: Option<u8>);
    family!(yx, tag: Option<u8>, w: f32);

    #[test]
    fn field_order_is_part_of_the_trace() {
        assert_eq!(complete::<A>(), "struct{x,y};f32;option;u8;");
        assert_ne!(trace::<A>(), trace::<B>());
    }

    #[test]
    fn every_variant_of_every_enum_is_traced() {
        assert_eq!(
            complete::<Collider>(),
            "struct{shape,tag,n};@0;@1;u32;\
             |@0=enum{Ball,Cuboid,Poly,Inner}#0:f32;#1:struct{hx,hy};f32;f32;#2:seq;tuple2;f32;f32;#3:option;@1;\
             |@1=enum{A,B,C}#0:#1:u64;#2:str;"
        );
        assert_eq!(trace::<Collider>(), trace::<Collider>());
    }

    /// What only the JSON schema used to guard: layouts inside later variants.
    #[test]
    fn later_variants_tell_layouts_apart() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Xy {
            None,
            P { x: f32, y: u8 },
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Yx {
            None,
            P { y: u8, x: f32 },
        }
        assert_ne!(trace::<Xy>(), trace::<Yx>(), "fields reordered in variant 1");
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum WEntity {
            A,
            B(Entity),
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum WString {
            A,
            B(String),
        }
        assert_ne!(trace::<WEntity>(), trace::<WString>(), "Entity is a u64 in postcard, String is not");
        // A generic enum is one type per set of arguments.
        assert_eq!(
            complete::<(Result<u8, ()>, Result<String, ()>)>(),
            "tuple2;@0;@1;|@0=enum{Ok,Err}#0:u8;#1:unit;|@1=enum{Ok,Err}#0:str;#1:unit;"
        );
        assert_ne!(trace::<(Result<u8, ()>, Result<String, ()>)>(), trace::<(Result<u8, ()>, Result<u32, ()>)>());
    }

    /// Shapes that made earlier versions of the probe miss a layout change.
    #[test]
    fn hard_shapes_are_traced_to_the_end() {
        fn check<P: for<'de> Deserialize<'de>, Q: for<'de> Deserialize<'de>>(what: &str) {
            let (p, q) = (report::<P>(), report::<Q>());
            assert!(p.complete && q.complete, "{what}: {}", p.text);
            assert!(p.text.contains("struct{w,tag}") && q.text.contains("struct{tag,w}"), "{what}: Meta not traced: {}", p.text);
            assert_ne!(p.text, q.text, "{what}");
        }
        check::<xy::Expr, yx::Expr>("recursive variants first, two recursive children");
        check::<xy::Wire, yx::Wire>("two recursive-first enums inside one variant");
        check::<xy::Body, yx::Body>("a recursive first variant, then a field");
        check::<xy::Power, yx::Power>("different enums with the same variant names");
        check::<xy::Nested, yx::Nested>("a generic enum nested three deep");
        check::<xy::Program, yx::Program>("a wide enum sharing nested enums");
        check::<xy::Script, yx::Script>("statements inside expressions, a field after two lists");
        check::<xy::Calc, yx::Calc>("many recursive variants before the leaf");
        check::<xy::E0, yx::E0>("eight mutually recursive enums, one leaf");
        check::<xy::Gear, yx::Gear>("validators that reject the first probe values");
        check::<xy::Part, yx::Part>("validators inside variants");
        check::<xy::Scene, yx::Scene>("fourteen levels of plain nesting");
        check::<xy::Node, yx::Node>("recursion through a sequence, an option and a map");
        check::<xy::ShallowDeep, yx::ShallowDeep>("an enum met shallow, then deep");
        check::<xy::Chunk, yx::Chunk>("big fixed arrays");
        check::<xy::Tiles, yx::Tiles>("an enum in every cell of a big array");
        check::<xy::Queue, yx::Queue>("about 1100 leaf variants");
    }

    /// Two different enums with the same path and name (block-local items, two versions of a
    /// crate) are two types.
    #[test]
    fn same_named_enums_are_told_apart() {
        let (ba, ca) = {
            #[derive(Deserialize)]
            #[allow(dead_code)]
            enum E {
                A,
                B { x: f32, n: u8 },
            }
            type Outer = E;
            let ba = {
                #[derive(Deserialize)]
                #[allow(dead_code)]
                enum E {
                    A,
                    B { n: u8, x: f32 },
                }
                complete::<(E, Outer)>()
            };
            let ca = {
                #[derive(Deserialize)]
                #[allow(dead_code)]
                enum E {
                    A,
                    B { x: f32, n: u8 },
                }
                complete::<(E, Outer)>()
            };
            (ba, ca)
        };
        assert_ne!(ba, ca);
    }

    /// What postcard does not write is not traced; an alias is not a variant.
    #[test]
    fn newtypes_and_aliases() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Meters(f32);
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Wrapped {
            a: Meters,
            b: u8,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Plain {
            a: f32,
            b: u8,
        }
        assert_eq!(complete::<Wrapped>(), complete::<Plain>());
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Aliased {
            A,
            #[serde(alias = "Bee")]
            B(u8),
        }
        let t = complete::<Aliased>();
        assert!(t.contains("absent"), "{t}");
    }

    #[test]
    fn recursive_types_terminate() {
        assert_eq!(complete::<Tree>(), "@0;|@0=enum{Leaf,Node}#0:#1:tuple2;@0;seq;@0;");
        assert!(complete::<Vec<Vec<Option<Box<Vec<u8>>>>>>().starts_with("seq;seq;option;seq;u8;"));
        // Nothing finishes: marked, and the probe still stops.
        let r = report::<Endless>();
        assert!(!r.complete && r.text.starts_with("@0;!|@0=enum{More}#0:@0;!") && !r.text.contains("<truncated>"), "{}", r.text);
    }

    #[test]
    fn budgets_mark_the_trace_truncated() {
        let r = trace_within::<xy::Program>(2, 1 << 18);
        assert!(!r.complete && r.text.ends_with("|<truncated>"), "{}", r.text);
        let r = trace_within::<Collider>(1024, 8);
        assert!(!r.complete && r.text.ends_with("|<truncated>"), "{}", r.text);
        // Deeper than MAX_DEPTH (4 levels per D<D<D<D<_>>>>): cut, marked, no stack overflow.
        type D4<T> = D<D<D<D<T>>>>;
        const { assert!(4 * 9 > MAX_DEPTH) };
        let r = report::<D4<D4<D4<D4<D4<D4<D4<D4<D4<u8>>>>>>>>>>();
        assert!(!r.complete && r.text.ends_with("|<truncated>"), "{}", r.text);
    }

    /// Validators that each accept a different value set: every stream gets its own values.
    #[test]
    fn every_stream_gets_its_own_values() {
        /// Accepted by ones only.
        fn sum_one<'de, De: Deserializer<'de>>(d: De) -> Result<Vec<f32>, De::Error> {
            let w = Vec::<f32>::deserialize(d)?;
            if (w.iter().sum::<f32>() - 1.0).abs() < 1e-6 { Ok(w) } else { Err(De::Error::custom("weights must sum to 1")) }
        }
        /// Accepted by ones and zeros.
        fn sign<'de, De: Deserializer<'de>>(d: De) -> Result<i8, De::Error> {
            let v = i8::deserialize(d)?;
            if (-1..=1).contains(&v) { Ok(v) } else { Err(De::Error::custom("sign")) }
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Mixed {
            P(#[serde(deserialize_with = "polygon")] Vec<[f32; 2]>),
            S(#[serde(deserialize_with = "sum_one")] Vec<f32>),
            R(#[serde(deserialize_with = "positive")] f32),
            G(#[serde(deserialize_with = "sign")] i8),
        }
        assert_eq!(complete::<Mixed>(), "@0;|@0=enum{P,S,R,G}#0:seq;tuple2;f32;f32;#1:seq;f32;#2:f32;#3:i8;");
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Both {
            #[serde(deserialize_with = "sum_one")]
            w: Vec<f32>,
            m: Mixed,
            #[serde(deserialize_with = "sign")]
            s: i8,
        }
        complete::<Both>();
    }

    /// Range checks that ones, varied values and zeros all fail.
    #[test]
    fn range_checks_meet_large_values() {
        fn sides<'de, De: Deserializer<'de>>(d: De) -> Result<u8, De::Error> {
            let v = u8::deserialize(d)?;
            if (3..=64).contains(&v) { Ok(v) } else { Err(De::Error::custom("3..=64 sides")) }
        }
        fn fov<'de, De: Deserializer<'de>>(d: De) -> Result<f32, De::Error> {
            let v = f32::deserialize(d)?;
            if (10.0..=170.0).contains(&v) { Ok(v) } else { Err(De::Error::custom("fov")) }
        }
        fn rate<'de, De: Deserializer<'de>>(d: De) -> Result<u32, De::Error> {
            let v = u32::deserialize(d)?;
            if (8000..=192_000).contains(&v) { Ok(v) } else { Err(De::Error::custom("sample rate")) }
        }
        fn path<'de, De: Deserializer<'de>>(d: De) -> Result<Vec<[f32; 2]>, De::Error> {
            let p = Vec::<[f32; 2]>::deserialize(d)?;
            if p.len() >= 4 { Ok(p) } else { Err(De::Error::custom("at least 4 points")) }
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Shape {
            Ball(#[serde(deserialize_with = "positive")] f32),
            Regular {
                #[serde(deserialize_with = "sides")]
                sides: u8,
                #[serde(deserialize_with = "positive")]
                radius: f32,
            },
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Rig {
            shape: Shape,
            #[serde(deserialize_with = "fov")]
            fov: f32,
            #[serde(deserialize_with = "rate")]
            rate: u32,
            #[serde(deserialize_with = "path")]
            path: Vec<[f32; 2]>,
        }
        complete::<Rig>();
    }

    /// Validators change which value sets a stream accepts, and the order the runs find enums
    /// in, but not the trace.
    #[test]
    fn validators_do_not_change_the_trace() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Kind {
            Spur,
            Helical(f32),
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Mat {
            Steel,
            Wood(u8),
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Part {
            Gear(Kind),
            Rod(Mat),
            Pin,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Mode {
            Idle,
            Run(u16),
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct MachineA {
            outline: Vec<[f32; 2]>,
            parts: Vec<Part>,
            mode: Mode,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct MachineB {
            #[serde(deserialize_with = "polygon")]
            outline: Vec<[f32; 2]>,
            parts: Vec<Part>,
            mode: Mode,
        }
        assert_eq!(complete::<MachineA>(), complete::<MachineB>());
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct GearPlain {
            radius: f32,
            teeth: u16,
            outline: Vec<[f32; 2]>,
            limits: Option<[f32; 2]>,
            meta: xy::Meta,
        }
        assert_eq!(complete::<xy::Gear>(), complete::<GearPlain>());
    }

    /// An error the impl swallows (`unwrap_or_default`) leaves the stream unfinished for that
    /// value set: postcard would read on from the wrong place.
    #[test]
    fn swallowed_errors_do_not_finish_a_stream() {
        fn lenient<'de, De: Deserializer<'de>, T: Deserialize<'de> + Default>(d: De) -> Result<T, De::Error> {
            Ok(T::deserialize(d).unwrap_or_default())
        }
        fn never<'de, De: Deserializer<'de>>(d: De) -> Result<f32, De::Error> {
            f32::deserialize(d)?;
            Err(De::Error::custom("never"))
        }
        #[derive(Deserialize, Default)]
        #[allow(dead_code)]
        struct PolyXy {
            #[serde(deserialize_with = "polygon")]
            pts: Vec<[f32; 2]>,
            w: f32,
            tag: Option<u8>,
        }
        #[derive(Deserialize, Default)]
        #[allow(dead_code)]
        struct PolyYx {
            #[serde(deserialize_with = "polygon")]
            pts: Vec<[f32; 2]>,
            tag: Option<u8>,
            w: f32,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct OuterXy {
            #[serde(deserialize_with = "lenient")]
            poly: PolyXy,
            n: u32,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct OuterYx {
            #[serde(deserialize_with = "lenient")]
            poly: PolyYx,
            n: u32,
        }
        // Rejected (and swallowed) under ones and zeros, read to its end under the other sets.
        let (a, b) = (complete::<OuterXy>(), complete::<OuterYx>());
        assert!(a.contains("struct{pts,w,tag}") && b.contains("struct{pts,tag,w}"), "{a}");
        assert_ne!(a, b);
        // Swallowed under every value set: never finished.
        #[derive(Deserialize, Default)]
        #[allow(dead_code)]
        struct Bad {
            #[serde(deserialize_with = "never")]
            x: f32,
            y: u8,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Lenient {
            #[serde(deserialize_with = "lenient")]
            bad: Bad,
            n: u32,
        }
        let r = report::<Lenient>();
        assert!(!r.complete && r.text.starts_with("struct{bad,n};struct{x,y};f32;") && r.text.ends_with('!'), "{}", r.text);
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum InVariant {
            A,
            B(#[serde(deserialize_with = "lenient")] Bad, u8),
        }
        let r = report::<InVariant>();
        assert!(!r.complete && r.text.contains("#1:tuple2;struct{x,y};f32;"), "{}", r.text);
        // The probe's own stop swallowed (too deep).
        type D8<T> = D<D<D<D<D<D<D<D<T>>>>>>>>;
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Deep {
            #[serde(deserialize_with = "lenient")]
            deep: Option<D8<D8<D8<D8<A>>>>>,
            n: u32,
        }
        let r = report::<Deep>();
        assert!(!r.complete, "{}", r.text);
    }

    /// A hand-written impl whose layout depends on values it reads: every path a value set
    /// takes is listed.
    #[test]
    fn value_dependent_layouts_list_each_path() {
        /// A version byte, then an `f32` (version 1) or a `(String, u8)`.
        struct Versioned;
        /// A flag, then an `f32` when it is set.
        struct Flagged;
        /// A sequence: a `u32` header, then `f32` elements.
        struct Framed;
        seq_impl!(Versioned, deserialize_tuple(2), |s| {
            let missing = || A::Error::custom("missing");
            let version: u8 = s.next_element()?.ok_or_else(missing)?;
            if version == 1 {
                let _: f32 = s.next_element()?.ok_or_else(missing)?;
            } else {
                let _: (String, u8) = s.next_element()?.ok_or_else(missing)?;
            }
        });
        seq_impl!(Flagged, deserialize_tuple(2), |s| {
            let present: bool = s.next_element()?.ok_or_else(|| A::Error::custom("missing"))?;
            if present {
                let _: Option<f32> = s.next_element()?;
            }
        });
        seq_impl!(Framed, deserialize_seq(), |s| {
            let _: Option<u32> = s.next_element()?;
            while s.next_element::<f32>()?.is_some() {}
        });
        assert_eq!(complete::<Versioned>(), "tuple2;u8;f32;~tuple2;u8;tuple2;str;u8;");
        assert_eq!(complete::<Flagged>(), "tuple2;bool;~tuple2;bool;f32;");
        // Elements that differ are all kept: a header plus items shows how many of each.
        assert_eq!(complete::<Framed>(), "seq;u32;~seq;u32;f32;f32;~seq;u32;f32;f32;f32;");
    }

    /// Recursion through an enum is closed by the variants being read, so a list that must not
    /// be empty can hold the enum it is in.
    #[test]
    fn non_empty_checks_on_recursive_lists() {
        fn non_empty<'de, De: Deserializer<'de>, T: Deserialize<'de>>(d: De) -> Result<Vec<T>, De::Error> {
            let v = Vec::<T>::deserialize(d)?;
            if v.is_empty() { Err(De::Error::custom("empty")) } else { Ok(v) }
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum CShape {
            Ball(f32),
            Compound(#[serde(deserialize_with = "non_empty")] Vec<CShape>),
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct BodyMany {
            shapes: Vec<CShape>,
        }
        assert_eq!(complete::<BodyMany>(), "struct{shapes};seq;@0;|@0=enum{Ball,Compound}#0:f32;#1:seq;@0;");
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Sequence {
            #[serde(deserialize_with = "non_empty")]
            steps: Vec<Step>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Step {
            Wait(f32),
            Fire { power: f32 },
            Seq(Sequence),
            Sel(Sequence),
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Brain {
            root: Sequence,
            tick: u32,
        }
        complete::<Brain>();
    }

    /// An enum met only deep inside plain nesting still gets detours to its variants' enums.
    #[test]
    fn enums_met_deep_are_finished() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Outer {
            Plain,
            Holds(Inner),
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Inner {
            X,
            Y(f32),
            Z(u8),
        }
        type D4<T> = D<D<D<D<T>>>>;
        let t = complete::<D4<D4<D4<D4<Outer>>>>>();
        assert!(t.ends_with("|@0=enum{Plain,Holds}#0:#1:@1;|@1=enum{X,Y,Z}#0:#1:f32;#2:u8;"), "{t}");
    }

    /// Requests postcard refuses stop the trace: such a type cannot be loaded at all.
    #[test]
    fn requests_postcard_refuses_stop_the_trace() {
        #[derive(Deserialize)]
        #[serde(tag = "t", content = "c")]
        #[allow(dead_code)]
        enum Adjacent {
            A(u8),
            B,
        }
        let r = report::<Adjacent>();
        assert!(!r.complete && r.text.contains("ident"), "{}", r.text);
        #[derive(Deserialize)]
        #[serde(tag = "t")]
        #[allow(dead_code)]
        enum Internal {
            A { x: u8 },
            B,
        }
        let r = report::<Internal>();
        assert!(!r.complete && r.text.contains("any"), "{}", r.text);
    }

    /// A recursive dive into a type with nothing finished stops at `MAX_DIVE` (and one bare
    /// read), so a type with many big recursive variants fits a small stack: a dive to
    /// `MAX_DEPTH` would need about 3 MB.
    #[cfg(not(target_os = "emscripten"))]
    #[test]
    fn first_runs_fit_a_small_stack() {
        type Big = [[[f32; 32]; 32]; 4];
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Deep {
            M0(Box<Deep>, Big),
            M1(Box<Deep>, Big),
            M2(Box<Deep>, Big),
            M3(Box<Deep>, Big),
            M4(Box<Deep>, Big),
            M5(Box<Deep>, Big),
            M6(Box<Deep>, Big),
            M7(Box<Deep>, Big),
            M8(Box<Deep>, Big),
            M9(Box<Deep>, Big),
            M10(Box<Deep>, Big),
            M11(Box<Deep>, Big),
            M12(Box<Deep>, Big),
            M13(Box<Deep>, Big),
            M14(Box<Deep>, Big),
            M15(Box<Deep>, Big),
            End(u8),
        }
        let r = std::thread::Builder::new().stack_size(2 << 20).spawn(report::<Deep>).expect("spawn").join().expect("trace");
        assert!(r.complete, "{}", r.text);
    }

    /// Nine nested sequences: four elements each (the large value set) overrun one run's node
    /// budget. That set is skipped for the stream, the rest is traced, and the trace says it
    /// was cut: what only that set would read is not in it.
    #[test]
    fn a_value_set_that_overruns_the_budget_marks_the_trace() {
        let r = report::<Vec<Vec<Vec<Vec<Vec<Vec<Vec<Vec<Vec<u8>>>>>>>>>>();
        assert!(!r.complete);
        assert_eq!(r.text, "seq;seq;seq;seq;seq;seq;seq;seq;seq;u8;|<truncated>");
    }

    /// A hand-written impl that reads a path per variant of an enum it reads (a version tag)
    /// shows each path: every finished record is kept, whichever run read it, and a recorded
    /// stream takes its replayed variants in turn.
    #[test]
    fn enum_tags_show_each_path() {
        #[derive(Deserialize, PartialEq)]
        enum Version {
            V1,
            V2,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Mat {
            Steel,
            Wood,
        }
        #[derive(Deserialize, PartialEq)]
        enum Ver5 {
            V1,
            V2,
            V3,
            V4,
            V5,
        }
        macro_rules! gears {
            ($gear:ident, $ver5:ident, $a:ty, $b:ty) => {
                struct $gear;
                seq_impl!($gear, deserialize_tuple(4), |s| {
                    let missing = || A::Error::custom("missing");
                    let version: Version = s.next_element()?.ok_or_else(missing)?;
                    let _: Mat = s.next_element()?.ok_or_else(missing)?;
                    if version == Version::V2 {
                        let _: $a = s.next_element()?.ok_or_else(missing)?;
                        let _: $b = s.next_element()?.ok_or_else(missing)?;
                    }
                });
                struct $ver5;
                seq_impl!($ver5, deserialize_tuple(3), |s| {
                    let missing = || A::Error::custom("missing");
                    match s.next_element::<Ver5>()?.ok_or_else(missing)? {
                        Ver5::V1 => drop(s.next_element::<f32>()?),
                        Ver5::V2 => drop(s.next_element::<u8>()?),
                        Ver5::V3 => drop(s.next_element::<f64>()?),
                        Ver5::V4 => drop(s.next_element::<u16>()?),
                        Ver5::V5 => drop(s.next_element::<($a, $b)>()?),
                    }
                });
            };
        }
        gears!(GearA, Ver5A, f32, u8);
        gears!(GearB, Ver5B, u8, f32);
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum HolderA {
            Nothing,
            Gear(GearA),
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum HolderB {
            Nothing,
            Gear(GearB),
        }
        let a = complete::<GearA>();
        assert!(a.contains("f32;u8;"), "{a}");
        assert_ne!(a, complete::<GearB>());
        assert_ne!(complete::<Ver5A>(), complete::<Ver5B>());
        assert_ne!(complete::<HolderA>(), complete::<HolderB>());
        assert_ne!(complete::<Vec<GearA>>(), complete::<Vec<GearB>>());
        // The tag's variants all explored at earlier reads: the gear's own read still takes V2.
        assert_ne!(complete::<(Version, Version, GearA)>(), complete::<(Version, Version, GearB)>());
    }

    /// A sequence whose elements read differently (a header, then items) keeps every element
    /// record, so a different header count shows.
    #[test]
    fn headers_and_items_are_told_apart() {
        struct Framed1;
        struct Framed2;
        seq_impl!(Framed1, deserialize_seq(), |s| {
            let _: Option<u32> = s.next_element()?;
            while s.next_element::<f32>()?.is_some() {}
        });
        seq_impl!(Framed2, deserialize_seq(), |s| {
            let _: Option<u32> = s.next_element()?;
            let _: Option<u32> = s.next_element()?;
            while s.next_element::<f32>()?.is_some() {}
        });
        assert_ne!(complete::<Framed1>(), complete::<Framed2>());
        assert_eq!(complete::<Vec<(u8, f32)>>(), "seq;tuple2;u8;f32;", "equal elements keep one record");
    }

    /// One enum used twice and two identical enums are one type in the trace, and so are a
    /// generic enum's instances whose arguments read the same; enums that differ stay apart.
    #[test]
    fn identical_enums_are_one_type() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Mode {
            Off,
            On(f32),
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Mode2 {
            Off,
            On(f32),
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum ModeU8 {
            Off,
            On(u8),
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Shared {
            a: Mode,
            b: Mode,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Split {
            a: Mode,
            b: Mode2,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Mixed {
            a: Mode,
            b: ModeU8,
        }
        let shared = complete::<Shared>();
        assert_eq!(shared, "struct{a,b};@0;@0;|@0=enum{Off,On}#0:#1:f32;");
        assert_eq!(complete::<Split>(), shared);
        assert_eq!(complete::<Mixed>(), "struct{a,b};@0;@1;|@0=enum{Off,On}#0:#1:f32;|@1=enum{Off,On}#0:#1:u8;");
        // Mutually recursive copies: minimized all the way down.
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum ExprA {
            Lit(f32),
            Neg(Box<ExprA>),
            Call(Box<StmtA>),
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum StmtA {
            Eval(ExprA),
            Nop,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum ExprB {
            Lit(f32),
            Neg(Box<ExprB>),
            Call(Box<StmtB>),
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum StmtB {
            Eval(ExprB),
            Nop,
        }
        assert_eq!(complete::<(ExprA, StmtA)>(), complete::<(ExprA, StmtB)>());
        assert_eq!(complete::<(ExprA, ExprB)>(), complete::<(ExprA, ExprA)>());
    }

    /// Recursion that only an option ends, inside lists that must not be empty: the option is
    /// read `None` where the recursion closes, so the lists hold an element.
    #[test]
    fn recursion_closes_at_the_option() {
        fn non_empty<'de, De: Deserializer<'de>, T: Deserialize<'de>>(d: De) -> Result<Vec<T>, De::Error> {
            let v = Vec::<T>::deserialize(d)?;
            if v.is_empty() { Err(De::Error::custom("empty")) } else { Ok(v) }
        }
        fn non_empty_map<'de, De: Deserializer<'de>, T: Deserialize<'de>>(
            d: De,
        ) -> Result<std::collections::BTreeMap<String, T>, De::Error> {
            let v = std::collections::BTreeMap::<String, T>::deserialize(d)?;
            if v.is_empty() { Err(De::Error::custom("empty")) } else { Ok(v) }
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Menu {
            title: String,
            #[serde(deserialize_with = "non_empty")]
            items: Vec<MenuItem>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct MenuItem {
            label: String,
            action: u32,
            submenu: Option<Box<Menu>>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct MenuP {
            title: String,
            items: Vec<MenuItemP>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct MenuItemP {
            label: String,
            action: u32,
            submenu: Option<Box<MenuP>>,
        }
        // The check moves the closing one level down, past the option (a false alarm when one
        // is added or removed: the bytes do not change).
        let (menu, plain) = (complete::<Menu>(), complete::<MenuP>());
        assert!(menu.ends_with("str;seq;struct{label,action,submenu};str;u32;option;^2;"), "{menu}");
        assert!(plain.ends_with("option;struct{title,items};str;seq;^2;"), "{plain}");
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Dir {
            #[serde(deserialize_with = "non_empty_map")]
            entries: std::collections::BTreeMap<String, DirEntry>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct DirEntry {
            size: u64,
            sub: Option<Box<Dir>>,
        }
        complete::<Dir>();
        // Without an option on the way, a sequence closes the recursion as before.
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Tree {
            kids: Vec<Tree>,
        }
        assert_eq!(complete::<Tree>(), "struct{kids};seq;struct{kids};seq;^1;");
        // A list that must hold an element, whose way out is an inner map or list left empty.
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Folder {
            #[serde(deserialize_with = "non_empty")]
            entries: Vec<Entry>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Entry {
            name: String,
            children: std::collections::BTreeMap<String, Folder>,
        }
        let folder = complete::<Folder>();
        assert!(folder.ends_with("struct{name,children};str;map;^2;"), "{folder}");
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Group {
            #[serde(deserialize_with = "non_empty")]
            members: Vec<Member>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Member {
            id: u32,
            subgroups: Vec<Group>,
        }
        complete::<Group>();
    }

    /// Several lists and maps around a recursion through an option close at their second
    /// occurrence when nothing needs them to hold an element: the tree stays small.
    #[test]
    fn many_containers_around_an_option_recursion() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Value {
            items: Vec<Value>,
            fields: std::collections::BTreeMap<String, Value>,
            index: std::collections::BTreeMap<u32, Value>,
            next: Option<Box<Value>>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code, clippy::vec_box)] // `Vec<Box<W6>>` is another visitor than `Vec<W6>`
        enum W6 {
            Leaf(u8),
            Node {
                a: Vec<W6>,
                b: Vec<Box<W6>>,
                c: std::collections::BTreeMap<String, W6>,
                d: std::collections::BTreeMap<u8, W6>,
                e: Option<Box<W6>>,
                f: Vec<Option<W6>>,
            },
        }
        // Each container nests in each other one once: about 4 KB (deferring them all past the
        // option made it overrun the node budget).
        let value = report::<Value>();
        assert!(value.complete && value.text.len() < 6000, "{}", value.text.len());
        complete::<W6>();
    }

    /// A recursion through an open-ended tuple closes like one through a sequence.
    #[test]
    fn recursion_through_an_open_tuple_closes() {
        struct Kids;
        impl<'de> Deserialize<'de> for Kids {
            fn deserialize<De: Deserializer<'de>>(d: De) -> Result<Self, De::Error> {
                struct Vis;
                impl<'de> serde::de::Visitor<'de> for Vis {
                    type Value = Kids;
                    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                        f.write_str("kids")
                    }
                    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut s: A) -> Result<Kids, A::Error> {
                        while s.next_element::<Open>()?.is_some() {}
                        Ok(Kids)
                    }
                }
                d.deserialize_tuple(usize::MAX, Vis)
            }
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Open {
            v: u8,
            kids: Kids,
        }
        assert_eq!(complete::<Open>(), "struct{v,kids};u8;tuple*;struct{v,kids};u8;tuple*;^1;");
    }

    /// An enum whose every variant recurses through an option or a sequence: a variant read with
    /// options empty shows the run a way out.
    #[test]
    fn enums_that_always_recurse_are_finished() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Step {
            Move { to: [f32; 2], secs: f32, then: Option<Box<Step>> },
            Say { line: String, then: Option<Box<Step>> },
            Wait { secs: f32, then: Option<Box<Step>> },
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Cutscene {
            name: String,
            first: Step,
        }
        assert_eq!(
            complete::<Cutscene>(),
            "struct{name,first};str;@0;|@0=enum{Move,Say,Wait}#0:struct{to,secs,then};tuple2;f32;f32;f32;option;@0;\
             #1:struct{line,then};str;option;@0;#2:struct{secs,then};f32;option;@0;"
        );
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Element {
            Div { class: String, children: Vec<Element> },
            Text { text: String, children: Vec<Element> },
        }
        assert_eq!(complete::<Element>(), "@0;|@0=enum{Div,Text}#0:struct{class,children};str;seq;@0;#1:struct{text,children};str;seq;@0;");
    }

    /// A check that refuses some variants of an enum field: a rejected value set is retried
    /// with other variants before it counts as rejected.
    #[test]
    fn checks_that_refuse_some_variants() {
        #[derive(Deserialize, PartialEq)]
        enum BodyKind {
            Fixed,
            Dynamic,
            Kinematic,
        }
        fn movable<'de, De: Deserializer<'de>>(d: De) -> Result<BodyKind, De::Error> {
            match BodyKind::deserialize(d)? {
                BodyKind::Fixed => Err(De::Error::custom("a spawner spawns movable bodies")),
                k => Ok(k),
            }
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Spawn {
            #[serde(deserialize_with = "movable")]
            kind: BodyKind,
            rate: f32,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct SpawnFree {
            kind: BodyKind,
            rate: f32,
        }
        assert_eq!(complete::<Vec<Spawn>>(), complete::<Vec<SpawnFree>>());
    }

    /// Runs that stop changing anything retry the variants given up on: realistic recursive
    /// types (a dialogue script), also deep inside plain structs.
    #[test]
    fn stalled_runs_retry_what_they_gave_up() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Script {
            Then(Box<Line>, Box<Script>),
            Last(Box<Line>),
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Line {
            Say(String, Choice),
            Branch(Choice, Fork, Box<Line>),
            End,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Choice {
            prompt: String,
            fork: Fork,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Fork(Box<Script>, String, Box<Script>);
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Dialogue {
            speaker: String,
            script: Script,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct W<T> {
            d: T,
        }
        type W12<T> = W<W<W<W<W<W<W<W<W<W<W<W<T>>>>>>>>>>>>;
        complete::<Dialogue>();
        complete::<W12<Dialogue>>();
    }

    /// A big fixed array next to an enum met once per run: every run reads the array again, and
    /// the node budget over all runs leaves room for that.
    #[test]
    fn big_arrays_beside_enums_fit_the_budget() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum K16 {
            V0(f32),
            V1(f32),
            V2(f32),
            V3(f32),
            V4(f32),
            V5(f32),
            V6(f32),
            V7(f32),
            V8(f32),
            V9(f32),
            V10(f32),
            V11(f32),
            V12(f32),
            V13(f32),
            V14(f32),
            V15(f32),
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Chunk {
            vox: [[[u8; 32]; 32]; 32],
            state: K16,
            more: K16,
            last: K16,
            again: K16,
        }
        complete::<Chunk>();
    }

    /// A hand-written impl that reads an option and then, inside it, a sequence with the same
    /// visitor is not recursion: the elements are traced.
    #[test]
    fn one_visitor_for_an_option_and_its_sequence() {
        struct MaybeList<T>(#[allow(dead_code)] Option<Vec<T>>);
        impl<'de, T: Deserialize<'de>> Deserialize<'de> for MaybeList<T> {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                struct V<T>(std::marker::PhantomData<T>);
                impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for V<T> {
                    type Value = MaybeList<T>;
                    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                        f.write_str("an optional list")
                    }
                    fn visit_none<E>(self) -> Result<Self::Value, E> {
                        Ok(MaybeList(None))
                    }
                    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
                        d.deserialize_seq(self)
                    }
                    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut s: A) -> Result<Self::Value, A::Error> {
                        let mut v = Vec::new();
                        while let Some(x) = s.next_element()? {
                            v.push(x);
                        }
                        Ok(MaybeList(Some(v)))
                    }
                }
                d.deserialize_option(V(std::marker::PhantomData))
            }
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Pt {
            x: u8,
            y: f32,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Pt2 {
            y: f32,
            x: u8,
        }
        assert_eq!(complete::<MaybeList<Pt>>(), "option;seq;struct{x,y};u8;f32;");
        assert_eq!(complete::<MaybeList<Pt2>>(), "option;seq;struct{y,x};f32;u8;");
    }

    /// Two recursions whose records read the same up to where they close, but that go back to
    /// different places, do not trace the same.
    #[test]
    fn recursions_say_where_they_go_back_to() {
        mod a {
            #[derive(serde::Deserialize)]
            #[allow(dead_code)]
            pub struct P {
                x: u8,
                y: f32,
                next: Option<Box<Q>>,
            }
            #[derive(serde::Deserialize)]
            #[allow(dead_code)]
            pub struct Q {
                y: f32,
                x: u8,
                next: Option<Box<P>>,
            }
        }
        mod b {
            #[derive(serde::Deserialize)]
            #[allow(dead_code)]
            pub struct P {
                x: u8,
                y: f32,
                next: Option<Box<Q>>,
            }
            #[derive(serde::Deserialize)]
            #[allow(dead_code)]
            pub struct Q {
                y: f32,
                x: u8,
                next: Option<Box<P1>>,
            }
            #[derive(serde::Deserialize)]
            #[allow(dead_code)]
            pub struct P1 {
                x: u8,
                y: f32,
                next: Option<Box<P1>>,
            }
        }
        let (ta, tb) = (complete::<a::P>(), complete::<b::P>());
        assert!(ta.ends_with("option;^2;") && tb.ends_with("option;^1;"), "{ta}\n{tb}");
    }

    /// A hand-written impl that reads a tag enum, then a layout per variant: every variant of
    /// the tag is taken where the main stream reads it, even after another read of the same
    /// type explored them all, and the payload enums met only on some paths are finished.
    #[test]
    fn every_variant_of_a_tag_read_in_the_main_stream() {
        #[derive(Deserialize, PartialEq, Clone, Copy)]
        enum Kind {
            Crate,
            Barrel,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum KindCopy {
            Crate,
            Barrel,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum CrateA {
            Small(u8, f32),
            Big(f32),
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum CrateB {
            Small(f32, u8),
            Big(f32),
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Fill {
            Oil(f32),
            Water,
        }
        macro_rules! item {
            ($name:ident, $crate_ty:ty) => {
                struct $name;
                impl<'de> Deserialize<'de> for $name {
                    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                        struct V;
                        impl<'de> serde::de::Visitor<'de> for V {
                            type Value = $name;
                            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                                f.write_str("item")
                            }
                            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut s: A) -> Result<$name, A::Error> {
                                let m = || A::Error::custom("missing");
                                match s.next_element::<Kind>()?.ok_or_else(m)? {
                                    Kind::Crate => {
                                        s.next_element::<$crate_ty>()?.ok_or_else(m)?;
                                    }
                                    Kind::Barrel => {
                                        s.next_element::<Fill>()?.ok_or_else(m)?;
                                    }
                                }
                                Ok($name)
                            }
                        }
                        d.deserialize_tuple(2, V)
                    }
                }
            };
        }
        item!(ItemA, CrateA);
        item!(ItemB, CrateB);
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct SpawnerA {
            default_kind: Kind,
            item: ItemA,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct SpawnerB {
            default_kind: Kind,
            item: ItemB,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct SpawnerCopyA {
            default_kind: KindCopy,
            item: ItemA,
        }
        let item = complete::<ItemA>();
        assert!(item.contains("tuple2;u8;f32;") && item.contains("Water"), "{item}");
        let (a, b) = (complete::<SpawnerA>(), complete::<SpawnerB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
        assert_eq!(a, complete::<SpawnerCopyA>(), "an identical copy of the tag type reads the same");
    }

    /// `deserialize_tuple(usize::MAX, ..)` ("as many as I read") is the same on 32- and 64-bit
    /// targets, and hands out elements like a sequence.
    #[test]
    fn open_ended_tuples_are_the_same_on_every_target() {
        struct Counted;
        impl<'de> Deserialize<'de> for Counted {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                struct V;
                impl<'de> serde::de::Visitor<'de> for V {
                    type Value = Counted;
                    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                        f.write_str("a count and that many floats")
                    }
                    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut s: A) -> Result<Counted, A::Error> {
                        let n: u32 = s.next_element()?.ok_or_else(|| A::Error::custom("count"))?;
                        for _ in 0..n {
                            s.next_element::<f32>()?.ok_or_else(|| A::Error::custom("float"))?;
                        }
                        Ok(Counted)
                    }
                }
                d.deserialize_tuple(usize::MAX, V)
            }
        }
        let text = complete::<Counted>();
        assert!(text.starts_with("tuple*;u32;") && text.len() < 200, "{text}");
    }

    /// A type that ends only when read bare, met first below eight explored enums, is read bare
    /// there.
    #[test]
    fn a_type_that_ends_only_bare_far_below() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum T {
            A(Option<Box<T>>, u8),
        }
        macro_rules! chain {
            ($($e:ident $n:ident;)*) => {$(
                #[derive(Deserialize)]
                #[allow(dead_code)]
                enum $e { V($n, u8), W($n, u16) }
            )*};
        }
        chain! { C0 C1; C1 C2; C2 C3; C3 C4; C4 C5; C5 C6; C6 C7; C7 T; }
        assert!(complete::<C0>().ends_with("|@8=enum{A}#0:tuple2;option;@8;u8;"));
        macro_rules! one {
            ($($e:ident $n:ident;)*) => {$(
                #[derive(Deserialize)]
                #[allow(dead_code)]
                enum $e { V($n) }
            )*};
        }
        one! { E0 E1; E1 E2; E2 E3; E3 E4; E4 E5; E5 E6; E6 E7; E7 Tv; }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Tv {
            Leaf(Vec<Tv>),
            Node(Option<Box<Tv>>),
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Wrap {
            a: E0,
        }
        complete::<Wrap>();
    }

    /// Twenty enums reading one another in a ring, two at a time: one variant of the last ends,
    /// the others are finished from it outward (the first only 14 enums deep).
    #[test]
    fn a_ring_of_enums_is_finished_from_its_only_end() {
        macro_rules! ring {
            ($($e:ident $a:ident $b:ident $c:ident;)*) => {$(
                #[derive(Deserialize)]
                #[allow(dead_code)]
                enum $e { R0(Box<$a>, Box<$b>), R1(Box<$c>, u8), R2(Box<$e>) }
            )*};
        }
        ring! {
            E0 E1 E2 E3; E1 E2 E3 E4; E2 E3 E4 E5; E3 E4 E5 E6; E4 E5 E6 E7; E5 E6 E7 E8; E6 E7 E8 E9;
            E7 E8 E9 E10; E8 E9 E10 E11; E9 E10 E11 E12; E10 E11 E12 E13; E11 E12 E13 E14;
            E12 E13 E14 E15; E13 E14 E15 E16; E14 E15 E16 E17; E15 E16 E17 E18; E16 E17 E18 E19;
            E17 E18 E19 E0; E18 E19 E0 E1;
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum E19 {
            R0(Box<E0>, Box<E1>),
            R1(Box<E19>, Box<E19>),
            Done(u8, f32),
        }
        let text = complete::<E0>();
        assert!(text.ends_with("|@19=enum{R0,R1,Done}#0:tuple2;@0;@1;#1:tuple2;@19;@19;#2:tuple2;u8;f32;"), "{text}");
    }

    /// The next element of `s`, which must be there.
    fn next<'de, T: Deserialize<'de>, A: serde::de::SeqAccess<'de>>(s: &mut A) -> Result<T, A::Error> {
        s.next_element::<T>()?.ok_or_else(|| A::Error::custom("missing"))
    }

    #[derive(Deserialize, PartialEq)]
    enum Look {
        Mesh,
        Sprite,
    }
    #[derive(Deserialize, PartialEq)]
    enum LookRev {
        Sprite,
        Mesh,
    }
    #[derive(Deserialize, PartialEq)]
    enum Shape6 {
        Circle,
        Box,
        Capsule,
        Segment,
        Poly,
        Heightfield,
    }

    /// A main-stream tag whose paths only some value sets accept or reach: each path is read
    /// under a value set that does (a site is headed for under the value set it was found with).
    #[test]
    fn tag_paths_under_the_value_sets_that_take_them() {
        // Sprite: a version that only `ones` passes (varied 2, zeros 0, large 48), then a payload.
        macro_rules! versioned {
            ($t:ident, $look:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(4), |s| {
                    if next::<$look, _>(&mut s)? == $look::Sprite {
                        if next::<u8, _>(&mut s)? != 1 {
                            return Err(A::Error::custom("version"));
                        }
                        next::<$p, _>(&mut s)?;
                        next::<$q, _>(&mut s)?;
                    } else {
                        next::<f32, _>(&mut s)?;
                    }
                });
            };
        }
        versioned!(VerA, Look, u8, f32);
        versioned!(VerB, Look, f32, u8);
        versioned!(RevA, LookRev, u8, f32);
        versioned!(RevB, LookRev, f32, u8);
        // Sprite: a reserved flag that must be false (ones and zeros), then a payload.
        macro_rules! reserved {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(4), |s| {
                    if next::<Look, _>(&mut s)? == Look::Sprite {
                        if next::<bool, _>(&mut s)? {
                            return Err(A::Error::custom("reserved"));
                        }
                        next::<$p, _>(&mut s)?;
                        next::<$q, _>(&mut s)?;
                    } else {
                        next::<f32, _>(&mut s)?;
                    }
                });
            };
        }
        reserved!(FlagA, u8, f32);
        reserved!(FlagB, f32, u8);
        // The tag is read only when a flag is false (ones and zeros), Heightfield beyond the
        // four variants the value sets turn through.
        macro_rules! legacy {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(4), |s| {
                    if !next::<bool, _>(&mut s)? && next::<Shape6, _>(&mut s)? == Shape6::Heightfield {
                        next::<$p, _>(&mut s)?;
                        next::<$q, _>(&mut s)?;
                    }
                });
            };
        }
        legacy!(LegacyA, u8, f32);
        legacy!(LegacyB, f32, u8);
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct BodyA {
            shapes: Vec<Shape6>,
            tail: LegacyA,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct BodyB {
            shapes: Vec<Shape6>,
            tail: LegacyB,
        }
        for (a, b) in [
            (complete::<VerA>(), complete::<VerB>()),
            (complete::<RevA>(), complete::<RevB>()),
            (complete::<FlagA>(), complete::<FlagB>()),
            (complete::<LegacyA>(), complete::<LegacyB>()),
            (complete::<BodyA>(), complete::<BodyB>()),
        ] {
            assert!(a.contains("u8;f32;") && b.contains("f32;u8;") && a != b, "{a}\n{b}");
        }
    }

    /// Runs that take a variant the main stream is then refused after do not make the main
    /// stream give up a value set it accepts with other variants.
    #[test]
    fn refused_variants_do_not_reject_the_value_set() {
        #[derive(Deserialize, PartialEq)]
        enum Ver9 {
            V0,
            V1,
            V2,
            V3,
            V4,
            V5,
            V6,
            V7,
            V8,
        }
        // Every version but V0 must be followed by 1 (ones only); a flag (varied, large) then
        // adds a payload.
        macro_rules! nine {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(5), |s| {
                    if next::<Ver9, _>(&mut s)? != Ver9::V0 && next::<u8, _>(&mut s)? != 1 {
                        return Err(A::Error::custom("version"));
                    }
                    if next::<bool, _>(&mut s)? {
                        next::<$p, _>(&mut s)?;
                        next::<$q, _>(&mut s)?;
                    }
                });
            };
        }
        nine!(NineA, u8, f32);
        nine!(NineB, f32, u8);
        let (a, b) = (complete::<NineA>(), complete::<NineB>());
        assert!(a.contains("bool;u8;f32;") && b.contains("bool;f32;u8;"), "{a}\n{b}");
    }

    /// A trace the run budget cut short is never complete, sites left included: with any
    /// budget, a complete trace is the whole trace.
    #[test]
    fn a_trace_cut_short_is_never_complete() {
        struct Tail;
        seq_impl!(Tail, deserialize_tuple(3), |s| {
            if next::<Shape6, _>(&mut s)? == Shape6::Heightfield {
                next::<u8, _>(&mut s)?;
                next::<f32, _>(&mut s)?;
            }
        });
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Late {
            first: [Shape6; 3],
            tail: Tail,
        }
        fn check<T: for<'de> Deserialize<'de>>() {
            let full = report::<T>();
            assert!(full.complete && full.text.contains("u8;f32;"), "{}", full.text);
            for runs in 1..full.runs {
                let r = trace_within::<T>(runs, usize::MAX);
                assert!(!r.complete || r.text == full.text, "{runs} runs: {}\n{}", r.text, full.text);
            }
        }
        check::<Tail>();
        check::<Late>();
    }

    /// Derived types with many main-stream enum reads (arrays of wide enums, a chunk of
    /// blocks) take a few runs per variant, not one per read and variant.
    #[test]
    fn many_main_stream_reads_stay_cheap() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum E16 {
            A0,
            A1,
            A2,
            A3,
            A4,
            A5,
            A6,
            A7,
            A8,
            A9,
            A10,
            A11,
            A12,
            A13,
            A14,
            A15,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Block {
            Air,
            Stone,
            Ore(u8),
            Water { level: u8 },
        }
        let grid = report::<[[E16; 32]; 32]>();
        assert!(grid.complete && grid.runs < 200, "{} runs", grid.runs);
        let chunk = report::<[[[Block; 16]; 16]; 16]>();
        assert!(chunk.complete && chunk.runs < 100, "{} runs", chunk.runs);
    }

    /// A tag read after a recursive tree in the main stream gets every variant too.
    #[test]
    fn a_tag_after_a_recursive_tree() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Node {
            kind: Shape6,
            children: Vec<Node>,
            tooltip: Option<Box<Node>>,
            slots: std::collections::BTreeMap<String, Node>,
            overlay: Option<Vec<Node>>,
        }
        macro_rules! doc {
            ($t:ident, $tail:ident, $p:ty, $q:ty) => {
                struct $tail;
                seq_impl!($tail, deserialize_tuple(3), |s| {
                    if next::<Shape6, _>(&mut s)? == Shape6::Heightfield {
                        next::<$p, _>(&mut s)?;
                        next::<$q, _>(&mut s)?;
                    }
                });
                #[derive(Deserialize)]
                #[allow(dead_code)]
                struct $t {
                    root: Node,
                    tail: $tail,
                }
            };
        }
        doc!(DocA, TailA, u8, f32);
        doc!(DocB, TailB, f32, u8);
        let (a, b) = (report::<DocA>(), report::<DocB>());
        assert!(a.complete && b.complete, "{}\n{}", a.text, b.text);
        assert!(a.text.contains("u8;f32;") && b.text.contains("f32;u8;"), "{}\n{}", a.text, b.text);
        assert!(a.runs < 200, "{} runs", a.runs);
    }

    #[derive(Deserialize, PartialEq)]
    enum Side {
        N,
        E,
        S,
        W,
    }

    fn opposite(a: &Side, b: &Side) -> bool {
        matches!((a, b), (Side::N, Side::S) | (Side::S, Side::N) | (Side::E, Side::W) | (Side::W, Side::E))
    }

    /// A check that compares two reads of one enum type (`from != to`) does not make the main
    /// stream give up a value set: a retry first takes the variants of a run that passed, so
    /// the legacy path only `zeros` reaches (version 0) is read.
    #[test]
    fn retries_take_variants_that_passed() {
        macro_rules! pipe {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(4), |s| {
                    let from = next::<Side, _>(&mut s)?;
                    let to = next::<Side, _>(&mut s)?;
                    if next::<u8, _>(&mut s)? == 0 {
                        next::<($p, $q), _>(&mut s)?;
                    } else {
                        next::<f32, _>(&mut s)?;
                    }
                    if from == to {
                        return Err(A::Error::custom("a pipe joins two different sides"));
                    }
                });
            };
        }
        pipe!(PipeA, u8, f32);
        pipe!(PipeB, f32, u8);
        let (a, b) = (complete::<PipeA>(), complete::<PipeB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
    }

    /// A tag variant the impl accepts only with a particular variant read after it (a
    /// combination check) is read with each of them in turn until one passes, whichever it is.
    #[test]
    fn a_tag_variant_that_needs_a_later_one() {
        #[derive(Deserialize, PartialEq)]
        enum K {
            A,
            B,
        }
        #[derive(Deserialize, PartialEq)]
        enum M {
            M0,
            M1,
            M2,
        }
        macro_rules! needs {
            ($t:ident, $m:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(3), |s| {
                    let k = next::<K, _>(&mut s)?;
                    if k == K::B {
                        next::<($p, $q), _>(&mut s)?;
                    }
                    if k == K::B && next::<M, _>(&mut s)? != M::$m {
                        return Err(A::Error::custom("B needs another mode"));
                    } else if k == K::A {
                        next::<M, _>(&mut s)?;
                    }
                });
            };
        }
        needs!(C0A, M0, u8, f32);
        needs!(C0B, M0, f32, u8);
        needs!(C2A, M2, u8, f32);
        needs!(C2B, M2, f32, u8);
        for (a, b) in [(complete::<C0A>(), complete::<C0B>()), (complete::<C2A>(), complete::<C2B>())] {
            assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
        }
    }

    /// A combination check on two header enums before (or after) a big grid of enums does not
    /// make every cell of the grid cost a run per variant.
    #[test]
    fn a_combination_check_beside_a_grid_stays_cheap() {
        #[derive(Deserialize, PartialEq)]
        enum Pump {
            Pump,
            Valve,
        }
        #[derive(Deserialize, PartialEq)]
        enum Power {
            Off,
            Low,
            High,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Tile {
            T0,
            T1,
            T2,
            T3,
            T4,
            T5,
            T6,
            T7,
        }
        macro_rules! machine {
            ($t:ident, $grid:ty, $early:expr) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(3), |s| {
                    let k = next::<Pump, _>(&mut s)?;
                    let p = next::<Power, _>(&mut s)?;
                    let bad = k == Pump::Valve && p != Power::High;
                    if $early && bad {
                        return Err(A::Error::custom("a valve needs high power"));
                    }
                    next::<$grid, _>(&mut s)?;
                    if bad {
                        return Err(A::Error::custom("a valve needs high power"));
                    }
                });
            };
        }
        machine!(Late32, [[Tile; 32]; 32], false);
        machine!(Early32, [[Tile; 32]; 32], true);
        machine!(Vox, [[[Tile; 16]; 16]; 16], false);
        let plain = report::<[[Tile; 32]; 32]>();
        for r in [report::<Late32>(), report::<Early32>(), report::<Vox>()] {
            assert!(r.complete && r.runs < plain.runs + 100, "{} runs (plain {}): {}", r.runs, plain.runs, r.text);
        }
    }

    /// A non-empty check made after later fields were read (`try_from`, a struct-level
    /// validator) is learned too, whichever field comes last: the traces complete, and read
    /// like the same check made right away.
    #[test]
    fn non_empty_checks_after_later_fields() {
        fn non_empty<'de, De: Deserializer<'de>, T: Deserialize<'de>>(d: De) -> Result<Vec<T>, De::Error> {
            let v = Vec::<T>::deserialize(d)?;
            if v.is_empty() { Err(De::Error::custom("empty")) } else { Ok(v) }
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct MenuRaw {
            items: Vec<MenuItem>,
            title: String,
        }
        #[derive(Deserialize)]
        #[serde(try_from = "MenuRaw")]
        #[allow(dead_code)]
        struct Menu {
            items: Vec<MenuItem>,
            title: String,
        }
        impl TryFrom<MenuRaw> for Menu {
            type Error = &'static str;
            fn try_from(r: MenuRaw) -> Result<Self, &'static str> {
                if r.items.is_empty() { Err("empty") } else { Ok(Menu { items: r.items, title: r.title }) }
            }
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct MenuItem {
            label: String,
            submenu: Option<Box<Menu>>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct MenuW {
            #[serde(deserialize_with = "non_empty")]
            items: Vec<MenuItemW>,
            title: String,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct MenuItemW {
            label: String,
            submenu: Option<Box<MenuW>>,
        }
        assert_eq!(complete::<Menu>(), complete::<MenuW>());
        // Another recursive list read after the checked one.
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct NodeRaw {
            items: Vec<NodeItem>,
            children: Vec<Node>,
        }
        #[derive(Deserialize)]
        #[serde(try_from = "NodeRaw")]
        #[allow(dead_code)]
        struct Node {
            items: Vec<NodeItem>,
            children: Vec<Node>,
        }
        impl TryFrom<NodeRaw> for Node {
            type Error = &'static str;
            fn try_from(r: NodeRaw) -> Result<Self, &'static str> {
                if r.items.is_empty() { Err("empty") } else { Ok(Node { items: r.items, children: r.children }) }
            }
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct NodeItem {
            sub: Option<Box<Node>>,
        }
        complete::<Node>();
    }

    /// A list that must hold an element, inside a recursion with two ways out (two options):
    /// it opens again past each, and the recursion ends.
    #[test]
    fn a_non_empty_recursion_with_two_ways_out() {
        fn non_empty<'de, De: Deserializer<'de>, T: Deserialize<'de>>(d: De) -> Result<Vec<T>, De::Error> {
            let v = Vec::<T>::deserialize(d)?;
            if v.is_empty() { Err(De::Error::custom("empty")) } else { Ok(v) }
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Menu {
            title: String,
            #[serde(deserialize_with = "non_empty")]
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Group {
            #[serde(deserialize_with = "non_empty")]
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Item {
            label: String,
            submenu: Option<Box<Menu>>,
            group: Option<Box<Group>>,
        }
        complete::<Menu>();
        complete::<Group>();
    }

    /// A check that refuses only some value sets (`weight != 0`, struct-level or by the field's
    /// type, before or after the recursion) learns nothing about the recursion below it: it
    /// traces like no check at all, also with an enum in the tree and one after it, beside
    /// another stream that reads the same recursion (what that read while a container was
    /// tried is forgotten with it), and with values checked after the tree (`min <= max`:
    /// opening a container again moves no value after it).
    #[test]
    fn checks_unrelated_to_emptiness_learn_nothing() {
        use std::collections::BTreeMap;
        use std::num::NonZeroU32;
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Kind {
            A,
            B(f32),
            C(u8, u8),
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct DocRaw {
            weight: u32,
            kind: Kind,
            next: Option<Box<Doc>>,
            items: Vec<Doc>,
            fields: BTreeMap<String, Doc>,
        }
        #[derive(Deserialize)]
        #[serde(try_from = "DocRaw")]
        #[allow(dead_code)]
        struct Doc(DocRaw);
        impl TryFrom<DocRaw> for Doc {
            type Error = &'static str;
            fn try_from(r: DocRaw) -> Result<Self, &'static str> {
                if r.weight == 0 { Err("weight") } else { Ok(Doc(r)) }
            }
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct DocNz {
            weight: NonZeroU32,
            kind: Kind,
            next: Option<Box<DocNz>>,
            items: Vec<DocNz>,
            fields: BTreeMap<String, DocNz>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct DocPlain {
            weight: u32,
            kind: Kind,
            next: Option<Box<DocPlain>>,
            items: Vec<DocPlain>,
            fields: BTreeMap<String, DocPlain>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Late {
            next: Option<Box<Late>>,
            items: Vec<Late>,
            map: BTreeMap<u8, Late>,
            kind: Kind,
            weight: NonZeroU32,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct LatePlain {
            next: Option<Box<LatePlain>>,
            items: Vec<LatePlain>,
            map: BTreeMap<u8, LatePlain>,
            kind: Kind,
            weight: u32,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Mode {
            M0,
            M1,
            M2,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Held<T> {
            tree: T,
            mode: Mode,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Tree {
            next: Option<Box<Tree>>,
            kids: Vec<Tree>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum F {
            P(Tree),
            Q,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Top<N> {
            f: F,
            tree: Tree,
            n: N,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Node {
            kids: Vec<Node>,
            next: Option<Box<Node>>,
            k: Kind,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Weighted<N> {
            kids: Vec<Node>,
            w: N,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Slot<T> {
            Empty,
            Full(T),
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Pair<X, Y> {
            x: X,
            y: Y,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Branch {
            w: u8,
            v: u8,
            kids: Vec<Branch>,
            map: BTreeMap<u8, Branch>,
        }
        let plain = complete::<DocPlain>();
        assert_eq!(complete::<Doc>(), plain);
        assert_eq!(complete::<DocNz>(), plain);
        assert_eq!(complete::<Held<Doc>>(), complete::<Held<DocPlain>>());
        assert_eq!(complete::<Late>(), complete::<LatePlain>());
        assert_eq!(complete::<Held<Late>>(), complete::<Held<LatePlain>>());
        assert_eq!(complete::<Top<NonZeroU32>>(), complete::<Top<u32>>());
        assert_eq!(complete::<Pair<Slot<Weighted<NonZeroU32>>, Node>>(), complete::<Pair<Slot<Weighted<u32>>, Node>>());
    }

    #[derive(Deserialize, PartialEq, Clone, Copy)]
    #[allow(dead_code)]
    enum Tile {
        Floor,
        Wall,
        Water,
        Lava,
        Spawn,
        Door,
        Key,
        Exit,
    }

    /// A list that must hold an element.
    fn non_empty_vec<'de, De: Deserializer<'de>, T: Deserialize<'de>>(d: De) -> Result<Vec<T>, De::Error> {
        let v = Vec::<T>::deserialize(d)?;
        if v.is_empty() { Err(De::Error::custom("empty")) } else { Ok(v) }
    }

    /// Checks over a whole grid of enums (exactly one spawn, at most one, no lava on the top
    /// layer, all different) cost a few runs per cell, and the traces complete.
    #[test]
    fn checks_over_a_grid_stay_cheap() {
        macro_rules! checked {
            ($t:ident, $raw:ident, $raw_name:tt, $grid:ty, |$g:ident| $ok:expr) => {
                #[derive(Deserialize)]
                #[allow(dead_code)]
                struct $raw {
                    name: String,
                    tiles: $grid,
                }
                #[derive(Deserialize)]
                #[serde(try_from = $raw_name)]
                struct $t;
                impl TryFrom<$raw> for $t {
                    type Error = &'static str;
                    fn try_from(r: $raw) -> Result<Self, &'static str> {
                        let $g = r.tiles;
                        if $ok { Ok($t) } else { Err("refused") }
                    }
                }
            };
        }
        fn spawns(t: &[Tile]) -> usize {
            t.iter().filter(|t| **t == Tile::Spawn).count()
        }
        checked!(One, OneRaw, "OneRaw", [[Tile; 8]; 8], |g| spawns(g.as_flattened()) == 1);
        checked!(AtMostOne, AtMostOneRaw, "AtMostOneRaw", [[Tile; 16]; 16], |g| spawns(g.as_flattened()) <= 1);
        checked!(NoLava, NoLavaRaw, "NoLavaRaw", [[[Tile; 8]; 8]; 4], |g| !g[3].as_flattened().contains(&Tile::Lava));
        checked!(Distinct, DistinctRaw, "DistinctRaw", [Tile; 8], |g| (0..8).all(|i| !g[..i].contains(&g[i])));
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct World<L> {
            level: L,
            seed: u64,
        }
        for (r, most) in [
            (report::<World<One>>(), 2700),
            (report::<World<AtMostOne>>(), 4800),
            (report::<World<NoLava>>(), 2000),
            (report::<World<Distinct>>(), 1000),
        ] {
            assert!(r.complete && r.runs < most, "{} runs: {}", r.runs, r.text);
        }
    }

    /// A tag variant that reads another enum which must be its last variant (only the latest
    /// format) is read with it, among eight.
    #[test]
    fn a_tag_variant_that_needs_the_last_of_eight() {
        #[derive(Deserialize, PartialEq)]
        enum Rec {
            Legacy,
            Simple,
            Modern,
        }
        #[derive(Deserialize, PartialEq)]
        #[allow(dead_code)]
        enum Format {
            F0,
            F1,
            F2,
            F3,
            F4,
            F5,
            F6,
            F7,
        }
        macro_rules! rec {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(3), |s| {
                    if next::<Rec, _>(&mut s)? == Rec::Modern {
                        if next::<Format, _>(&mut s)? != Format::F7 {
                            return Err(A::Error::custom("only the latest format"));
                        }
                        next::<($p, $q), _>(&mut s)?;
                    } else {
                        next::<u16, _>(&mut s)?;
                    }
                });
            };
        }
        rec!(RecA, u8, f32);
        rec!(RecB, f32, u8);
        let (a, b) = (complete::<RecA>(), complete::<RecB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
    }

    /// A tag variant that needs a particular pair of later reads (a straight pipe joins
    /// opposite sides) is read with one in the main stream: later reads turn by strides, alone
    /// and in a list.
    #[test]
    fn a_tag_variant_that_needs_a_pair_of_later_reads() {
        #[derive(Deserialize, PartialEq)]
        enum Kind {
            Straight,
            Bend,
        }
        macro_rules! pipe {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(4), |s| {
                    let kind = next::<Kind, _>(&mut s)?;
                    let (from, to) = (next::<Side, _>(&mut s)?, next::<Side, _>(&mut s)?);
                    if kind == Kind::Straight {
                        if !opposite(&from, &to) {
                            return Err(A::Error::custom("a straight pipe joins opposite sides"));
                        }
                        next::<($p, $q), _>(&mut s)?;
                    } else {
                        if from == to || opposite(&from, &to) {
                            return Err(A::Error::custom("a bend joins two sides at a right angle"));
                        }
                        next::<f32, _>(&mut s)?;
                    }
                });
            };
        }
        pipe!(PipeA, u8, f32);
        pipe!(PipeB, f32, u8);
        let (a, b) = (complete::<PipeA>(), complete::<PipeB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
        let (a, b) = (complete::<Vec<PipeA>>(), complete::<Vec<PipeB>>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
    }

    /// A try_from non-empty check on one list of a type that recurses through two (rows and
    /// overlays): the checked list is learned, and the recursion still ends through the other,
    /// whichever field comes first.
    #[test]
    fn a_learned_list_leaves_the_other_way_out() {
        macro_rules! panel {
            ($t:ident, $raw:ident, $raw_name:tt, $row:ident, { $($f:ident: $ty:ty),* }) => {
                #[derive(Deserialize)]
                #[allow(dead_code)]
                struct $raw {
                    $($f: $ty,)*
                }
                #[derive(Deserialize)]
                #[serde(try_from = $raw_name)]
                #[allow(dead_code)]
                struct $t(Vec<$row>);
                impl TryFrom<$raw> for $t {
                    type Error = &'static str;
                    fn try_from(r: $raw) -> Result<Self, &'static str> {
                        if r.rows.is_empty() { Err("a panel needs a row") } else { Ok($t(r.rows)) }
                    }
                }
                #[derive(Deserialize)]
                #[allow(dead_code)]
                struct $row {
                    cells: Vec<$t>,
                }
            };
        }
        panel!(Panel, PanelRaw, "PanelRaw", Row, { rows: Vec<Row>, overlays: Vec<Panel> });
        panel!(Panel2, Panel2Raw, "Panel2Raw", Row2, { overlays: Vec<Panel2>, rows: Vec<Row2> });
        complete::<Panel>();
        complete::<Panel2>();
    }

    /// A non-empty recursive list behind a check that refuses some value sets first (`layer <
    /// 32`, a validator on an enum field), also inside a variant: learned from every refused
    /// run, not only from the last one.
    #[test]
    fn non_empty_lists_behind_other_checks() {
        fn layer<'de, De: Deserializer<'de>>(d: De) -> Result<u8, De::Error> {
            let v = u8::deserialize(d)?;
            if v < 32 { Ok(v) } else { Err(De::Error::custom("layer < 32")) }
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Menu {
            #[serde(deserialize_with = "layer")]
            layer: u8,
            title: String,
            #[serde(deserialize_with = "non_empty_vec")]
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Item {
            label: String,
            submenu: Option<Box<Menu>>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Widget {
            Label(String),
            Menu(Menu),
        }
        #[derive(Deserialize, PartialEq)]
        enum Body {
            Static,
            Dynamic,
        }
        fn movable<'de, De: Deserializer<'de>>(d: De) -> Result<Body, De::Error> {
            let k = Body::deserialize(d)?;
            if k == Body::Static { Err(De::Error::custom("static")) } else { Ok(k) }
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Moving {
            #[serde(deserialize_with = "movable")]
            kind: Body,
            #[serde(deserialize_with = "non_empty_vec")]
            items: Vec<MovingItem>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct MovingItem {
            label: String,
            submenu: Option<Box<Moving>>,
        }
        complete::<Menu>();
        complete::<Widget>();
        complete::<Moving>();
    }

    /// A non-empty recursive list with four ways out (options, lists, maps) reopens past them
    /// within the budget.
    #[test]
    fn a_non_empty_recursion_with_many_ways_out() {
        use std::collections::BTreeMap;
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Menu {
            title: String,
            #[serde(deserialize_with = "non_empty_vec")]
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Item {
            label: String,
            submenu: Option<Box<Menu>>,
            context: Option<(Box<Menu>, [f32; 2])>,
            children: Vec<Menu>,
            named: BTreeMap<String, Menu>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Tree {
            title: String,
            #[serde(deserialize_with = "non_empty_vec")]
            items: Vec<Branch>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code, clippy::vec_box)] // a boxed element is another way out
        struct Branch {
            label: String,
            children: Vec<Tree>,
            boxed: Vec<Box<Tree>>,
            named: BTreeMap<String, Tree>,
        }
        complete::<Menu>();
        complete::<Tree>();
    }

    /// A check that two reads of one enum are equal keeps every value set: the version-1 path
    /// that only `ones` reaches is read.
    #[test]
    fn checks_that_two_reads_are_equal() {
        #[derive(Deserialize, PartialEq)]
        #[allow(dead_code)]
        enum Medium {
            Water,
            Steam,
            Oil,
            Air,
        }
        macro_rules! joint {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(4), |s| {
                    if next::<Medium, _>(&mut s)? != next::<Medium, _>(&mut s)? {
                        return Err(A::Error::custom("one medium"));
                    }
                    match next::<u8, _>(&mut s)? {
                        0 => {
                            next::<f32, _>(&mut s)?;
                        }
                        1 => {
                            next::<($p, $q), _>(&mut s)?;
                        }
                        _ => return Err(A::Error::custom("unknown version")),
                    }
                });
            };
        }
        joint!(JointA, u8, f32);
        joint!(JointB, f32, u8);
        let (a, b) = (complete::<JointA>(), complete::<JointB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
        complete::<Vec<JointA>>();
    }

    /// A pair of enums checked apart (`from != to`) after a grid of enums, and a grid of such
    /// pairs: the grid's reads are not blamed for the pair's refusals.
    #[test]
    fn a_grid_beside_a_checked_pair() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct PipeRaw {
            from: Side,
            to: Side,
            flow: f32,
        }
        #[derive(Deserialize)]
        #[serde(try_from = "PipeRaw")]
        struct Pipe;
        impl TryFrom<PipeRaw> for Pipe {
            type Error = &'static str;
            fn try_from(r: PipeRaw) -> Result<Self, &'static str> {
                if r.from == r.to { Err("a pipe joins two different sides") } else { Ok(Pipe) }
            }
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Chunk {
            tiles: [[Tile; 32]; 32],
            inlet: Pipe,
        }
        let r = report::<Chunk>();
        assert!(r.complete && r.runs < 300, "{} runs: {}", r.runs, r.text);
        let r = report::<[[Pipe; 8]; 8]>();
        assert!(r.complete && r.runs < 1500, "{} runs: {}", r.runs, r.text);
    }

    /// A tag path that needs a later pair to pass its own check (`from != to` after version 2
    /// and mode 1) is read: the turns move later reads apart.
    #[test]
    fn a_tag_path_before_a_checked_pair() {
        #[derive(Deserialize, PartialEq)]
        #[allow(dead_code)]
        enum Ver {
            V0,
            V1,
            V2,
        }
        macro_rules! rv2 {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(5), |s| {
                    if next::<Ver, _>(&mut s)? == Ver::V2 {
                        if next::<u8, _>(&mut s)? == 1 {
                            next::<($p, $q), _>(&mut s)?;
                        } else {
                            next::<f32, _>(&mut s)?;
                        }
                    }
                    if next::<Side, _>(&mut s)? == next::<Side, _>(&mut s)? {
                        return Err(A::Error::custom("two different sides"));
                    }
                });
            };
        }
        rv2!(RV2A, u8, f32);
        rv2!(RV2B, f32, u8);
        let (a, b) = (complete::<RV2A>(), complete::<RV2B>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
    }

    /// A tag read after the reads it is checked against (`from`, `to`, then the kind of pipe):
    /// a forced variant's turns turn the reads before its site too, whether the payload is read
    /// before the check or after it, alone and in a list.
    #[test]
    fn a_tag_read_after_the_reads_it_is_checked_against() {
        #[derive(Deserialize, PartialEq)]
        enum Kind {
            Bend,
            Straight,
        }
        macro_rules! pipe {
            ($t:ident, $p:ty, $q:ty, $late:literal) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(4), |s| {
                    let (from, to) = (next::<Side, _>(&mut s)?, next::<Side, _>(&mut s)?);
                    let straight = next::<Kind, _>(&mut s)? == Kind::Straight;
                    if $late {
                        if straight {
                            next::<($p, $q), _>(&mut s)?;
                        } else {
                            next::<f32, _>(&mut s)?;
                        }
                    }
                    if straight != opposite(&from, &to) || from == to {
                        return Err(A::Error::custom("straight joins opposite sides, a bend two at a right angle"));
                    }
                    if !$late {
                        if straight {
                            next::<($p, $q), _>(&mut s)?;
                        } else {
                            next::<f32, _>(&mut s)?;
                        }
                    }
                });
            };
        }
        pipe!(PipeA, u8, f32, false);
        pipe!(PipeB, f32, u8, false);
        pipe!(LateA, u8, f32, true);
        pipe!(LateB, f32, u8, true);
        let (a, b) = (complete::<PipeA>(), complete::<PipeB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
        let (a, b) = (complete::<LateA>(), complete::<LateB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
        let (a, b) = (complete::<Vec<PipeA>>(), complete::<Vec<PipeB>>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
    }

    /// A variant of the tag that is always refused (a retired kind) does not take the turns
    /// away from the variants of the same site that need a pair of later reads.
    #[test]
    fn a_refused_variant_leaves_the_others_their_turns() {
        #[derive(Deserialize, PartialEq)]
        enum Kind {
            Bend,
            Retired,
            Straight,
        }
        macro_rules! pipe {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(4), |s| {
                    let kind = next::<Kind, _>(&mut s)?;
                    let (from, to) = (next::<Side, _>(&mut s)?, next::<Side, _>(&mut s)?);
                    match kind {
                        Kind::Retired => return Err(A::Error::custom("retired")),
                        Kind::Straight if !opposite(&from, &to) => return Err(A::Error::custom("opposite sides")),
                        Kind::Straight => {
                            next::<($p, $q), _>(&mut s)?;
                        }
                        Kind::Bend if from == to || opposite(&from, &to) => return Err(A::Error::custom("a right angle")),
                        Kind::Bend => {
                            next::<f32, _>(&mut s)?;
                        }
                    }
                });
            };
        }
        pipe!(PipeA, u8, f32);
        pipe!(PipeB, f32, u8);
        let (a, b) = (complete::<PipeA>(), complete::<PipeB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
    }

    /// A tag variant that needs a particular variant of a later read that is no site (no run
    /// that got through read it), of a type read before (twice, or in a list): that read turns
    /// with the variant's turns.
    #[test]
    fn a_tag_variant_checked_against_a_read_that_is_no_site() {
        #[derive(Deserialize, PartialEq)]
        enum Rec {
            Legacy,
            Simple,
            Modern,
        }
        #[derive(Deserialize, PartialEq)]
        #[allow(dead_code)]
        enum Format {
            F0,
            F1,
            F2,
            F3,
            F4,
            F5,
            F6,
            F7,
        }
        macro_rules! rec {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(3), |s| {
                    if next::<Rec, _>(&mut s)? == Rec::Modern {
                        if next::<Format, _>(&mut s)? != Format::F7 {
                            return Err(A::Error::custom("only the latest format"));
                        }
                        next::<($p, $q), _>(&mut s)?;
                    } else {
                        next::<u16, _>(&mut s)?;
                    }
                });
            };
        }
        rec!(RecA, u8, f32);
        rec!(RecB, f32, u8);
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Doc<R> {
            input: Format,
            output: Format,
            rec: R,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Docs<R> {
            formats: Vec<Format>,
            rec: R,
        }
        let (a, b) = (complete::<Doc<RecA>>(), complete::<Doc<RecB>>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
        let (a, b) = (complete::<Docs<RecA>>(), complete::<Docs<RecB>>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
    }

    /// A value set the main stream was refused under because a list another stream later
    /// learned closed empty there is read again: the version-1 path only `ones` takes shows,
    /// also inside a variant.
    #[test]
    fn a_learned_list_reopens_the_value_sets_it_refused() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Menu {
            title: String,
            #[serde(deserialize_with = "non_empty_vec")]
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Item {
            label: String,
            submenu: Option<Box<Menu>>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Widget {
            Menu(Menu),
            Spacer,
        }
        macro_rules! ui {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(4), |s| {
                    match next::<u8, _>(&mut s)? {
                        0 => {
                            next::<f32, _>(&mut s)?;
                        }
                        1 => {
                            next::<($p, $q), _>(&mut s)?;
                        }
                        _ => return Err(A::Error::custom("unknown version")),
                    }
                    next::<Widget, _>(&mut s)?;
                    next::<Menu, _>(&mut s)?;
                });
            };
        }
        ui!(UiA, u8, f32);
        ui!(UiB, f32, u8);
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Doc<U> {
            Page(U),
            Blank,
        }
        let (a, b) = (complete::<UiA>(), complete::<UiB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
        let (a, b) = (complete::<Doc<UiA>>(), complete::<Doc<UiB>>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
    }

    /// Retries of a value set the main stream was refused under take the variants a check
    /// needs: the third of three; two reads of one type in an order the lowest variants do not
    /// come in (a head slot and a weapon slot); a variant and a tag that must not match; the
    /// first variant of a tag always refused.
    #[test]
    fn retries_reach_the_variants_a_check_needs() {
        #[derive(Deserialize, PartialEq)]
        enum Blend {
            Opaque,
            Alpha,
            Additive,
        }
        macro_rules! material {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(4), |s| {
                    next::<[Blend; 3], _>(&mut s)?;
                    let default = next::<Blend, _>(&mut s)?;
                    match next::<u8, _>(&mut s)? {
                        0 => {
                            next::<f32, _>(&mut s)?;
                        }
                        1 if default == Blend::Additive => {
                            next::<($p, $q), _>(&mut s)?;
                        }
                        _ => return Err(A::Error::custom("v1 glows: additive")),
                    }
                });
            };
        }
        material!(MaterialA, u8, f32);
        material!(MaterialB, f32, u8);
        let (a, b) = (complete::<MaterialA>(), complete::<MaterialB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");

        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Thing {
            Weapon { kind: Side, dmg: f32 },
            Armor(Side, u16),
            Potion(Side),
            Key(u32),
            Note(String),
        }
        #[derive(Deserialize)]
        struct EquipRaw {
            head: Option<Thing>,
            weapon: Option<Thing>,
        }
        #[derive(Deserialize)]
        #[serde(try_from = "EquipRaw")]
        struct Equip;
        impl TryFrom<EquipRaw> for Equip {
            type Error = &'static str;
            fn try_from(r: EquipRaw) -> Result<Self, &'static str> {
                let ok = matches!(r.head, None | Some(Thing::Armor(..))) && matches!(r.weapon, None | Some(Thing::Weapon { .. }));
                if ok { Ok(Equip) } else { Err("a slot holds the wrong thing") }
            }
        }
        complete::<Vec<Equip>>();

        #[derive(Deserialize, PartialEq)]
        enum Mode {
            Idle,
            Walk,
            Run,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Motion {
            Idle,
            Walk { speed: f32 },
            Run { speed: f32 },
        }
        #[derive(Deserialize)]
        struct CtrlRaw {
            motion: Motion,
            prev: Mode,
            recent: [Mode; 2],
        }
        #[derive(Deserialize)]
        #[serde(try_from = "CtrlRaw")]
        struct Ctrl;
        impl TryFrom<CtrlRaw> for Ctrl {
            type Error = &'static str;
            fn try_from(r: CtrlRaw) -> Result<Self, &'static str> {
                let mode = match r.motion {
                    Motion::Idle => Mode::Idle,
                    Motion::Walk { .. } => Mode::Walk,
                    Motion::Run { .. } => Mode::Run,
                };
                if r.prev == mode || r.recent[0] == r.recent[1] { Err("a change of mode") } else { Ok(Ctrl) }
            }
        }
        complete::<Vec<Ctrl>>();

        #[derive(Deserialize, PartialEq)]
        enum Kind {
            Legacy,
            Bend,
        }
        struct Pipe;
        seq_impl!(Pipe, deserialize_tuple(3), |s| {
            let kind = next::<Kind, _>(&mut s)?;
            let (from, to) = (next::<Side, _>(&mut s)?, next::<Side, _>(&mut s)?);
            if kind == Kind::Legacy || from == to || opposite(&from, &to) {
                return Err(A::Error::custom("bends only, at a right angle"));
            }
        });
        complete::<Vec<Pipe>>();
    }

    /// A value set refused for want of a variant not explored yet (version 1 files are
    /// compressed) is read with it once the retries explore it.
    #[test]
    fn a_variant_not_explored_yet_does_not_reject_the_value_set() {
        #[derive(Deserialize, PartialEq)]
        enum Compression {
            None,
            Zstd,
        }
        macro_rules! file {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(3), |s| {
                    match next::<u8, _>(&mut s)? {
                        0 => {
                            next::<Compression, _>(&mut s)?;
                            next::<f32, _>(&mut s)?;
                        }
                        1 if next::<Compression, _>(&mut s)? == Compression::Zstd => {
                            next::<($p, $q), _>(&mut s)?;
                        }
                        _ => return Err(A::Error::custom("version 1 files are compressed")),
                    }
                });
            };
        }
        file!(FileA, u8, f32);
        file!(FileB, f32, u8);
        let (a, b) = (complete::<FileA>(), complete::<FileB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
    }

    /// A main stream that gets through only with every option `None` (a motor or a spring,
    /// not both) is incomplete, not a panic: the bare run that read it makes no sites.
    #[test]
    fn a_main_stream_that_ends_only_bare() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Joint {
            Hinge,
            Slider,
        }
        #[derive(Deserialize)]
        struct DriveRaw {
            #[allow(dead_code)]
            joint: Joint,
            motor: Option<f32>,
            spring: Option<f32>,
        }
        #[derive(Deserialize)]
        #[serde(try_from = "DriveRaw")]
        struct Drive;
        impl TryFrom<DriveRaw> for Drive {
            type Error = &'static str;
            fn try_from(r: DriveRaw) -> Result<Self, &'static str> {
                if r.motor.is_some() && r.spring.is_some() { Err("a motor or a spring, not both") } else { Ok(Drive) }
            }
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Wheel {
            drive: Drive,
            radius: f32,
        }
        let r = report::<Wheel>();
        assert!(!r.complete && r.text.split('|').next().is_some_and(|m| m.ends_with('!')), "{}", r.text);
    }

    /// A finished variant replayed takes, below it, the variants of the first run that read it
    /// to its end (they passed its checks: a pipe joins two different sides).
    #[test]
    fn a_replayed_variant_takes_the_variants_that_passed() {
        #[derive(Deserialize)]
        struct PipeRaw {
            from: Side,
            to: Side,
            #[allow(dead_code)]
            flow: f32,
        }
        #[derive(Deserialize)]
        #[serde(try_from = "PipeRaw")]
        struct Pipe;
        impl TryFrom<PipeRaw> for Pipe {
            type Error = &'static str;
            fn try_from(r: PipeRaw) -> Result<Self, &'static str> {
                if r.from == r.to { Err("a pipe joins two different sides") } else { Ok(Pipe) }
            }
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Part {
            Belt(f32),
            Pipe(Pipe),
        }
        complete::<Part>();
        complete::<[Part; 4]>();
    }

    /// Below a learned list opened again, an option met for the first time reads `None`; one
    /// the impl needs `Some` there (an item does something: an action or a submenu) is learned
    /// like the list, also as a check on the whole menu and inside a variant.
    #[test]
    fn options_cut_below_a_reopened_list_are_learned() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Menu {
            title: String,
            #[serde(deserialize_with = "non_empty_vec")]
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        struct ItemRaw {
            #[allow(dead_code)]
            label: String,
            action: Option<String>,
            submenu: Option<Box<Menu>>,
        }
        #[derive(Deserialize)]
        #[serde(try_from = "ItemRaw")]
        struct Item;
        impl TryFrom<ItemRaw> for Item {
            type Error = &'static str;
            fn try_from(r: ItemRaw) -> Result<Self, &'static str> {
                if r.action.is_none() && r.submenu.is_none() { Err("an item does something") } else { Ok(Item) }
            }
        }
        #[derive(Deserialize)]
        struct BarRaw {
            items: Vec<BarItem>,
        }
        #[derive(Deserialize)]
        struct BarItem {
            action: Option<String>,
            submenu: Option<Box<Bar>>,
        }
        #[derive(Deserialize)]
        #[serde(try_from = "BarRaw")]
        struct Bar;
        impl TryFrom<BarRaw> for Bar {
            type Error = &'static str;
            fn try_from(r: BarRaw) -> Result<Self, &'static str> {
                let idle = r.items.iter().any(|i| i.action.is_none() && i.submenu.is_none());
                if r.items.is_empty() || idle { Err("every item does something") } else { Ok(Bar) }
            }
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Ui {
            Menu(Menu),
            Hidden,
        }
        complete::<Menu>();
        complete::<Bar>();
        complete::<Ui>();
    }

    /// A pipe impl that also checks the two reads before its tag (`from != to`) at once: a turn
    /// refused there before the site is a refused turn, not a lost way, so the reads before
    /// the site keep turning until they hold opposite sides (also through a validated struct).
    #[test]
    fn a_check_before_the_site_keeps_the_reads_before_it_turning() {
        #[derive(Deserialize, PartialEq)]
        enum Kind {
            Bend,
            Straight,
        }
        macro_rules! pipe {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(4), |s| {
                    let from = next::<Side, _>(&mut s)?;
                    let to = next::<Side, _>(&mut s)?;
                    if from == to {
                        return Err(A::Error::custom("a pipe joins two different sides"));
                    }
                    let straight = next::<Kind, _>(&mut s)? == Kind::Straight;
                    if straight != opposite(&from, &to) {
                        return Err(A::Error::custom("straight pipes join opposite sides"));
                    }
                    if straight {
                        next::<($p, $q), _>(&mut s)?;
                    } else {
                        next::<f32, _>(&mut s)?;
                    }
                });
            };
        }
        pipe!(PipeA, u8, f32);
        pipe!(PipeB, f32, u8);
        #[derive(Deserialize)]
        struct EndsRaw {
            from: Side,
            to: Side,
        }
        #[derive(Deserialize)]
        #[serde(try_from = "EndsRaw")]
        struct Ends(bool);
        impl TryFrom<EndsRaw> for Ends {
            type Error = &'static str;
            fn try_from(r: EndsRaw) -> Result<Self, &'static str> {
                if r.from == r.to { Err("two different sides") } else { Ok(Ends(opposite(&r.from, &r.to))) }
            }
        }
        macro_rules! ends {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(3), |s| {
                    let Ends(opposite) = next::<Ends, _>(&mut s)?;
                    let straight = next::<Kind, _>(&mut s)? == Kind::Straight;
                    if straight != opposite {
                        return Err(A::Error::custom("straight pipes join opposite sides"));
                    }
                    if straight {
                        next::<($p, $q), _>(&mut s)?;
                    } else {
                        next::<f32, _>(&mut s)?;
                    }
                });
            };
        }
        ends!(EndsA, u8, f32);
        ends!(EndsB, f32, u8);
        let (a, b) = (complete::<PipeA>(), complete::<PipeB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
        let (a, b) = (complete::<Vec<PipeA>>(), complete::<Vec<PipeB>>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
        let (a, b) = (complete::<EndsA>(), complete::<EndsB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
    }

    /// A refusal narrowed down by halves turns the reads the refused run made, not those of
    /// the run that got through: the last of eight formats a modern record needs is reached
    /// behind an enum read before it.
    #[test]
    fn a_narrowed_down_refusal_turns_the_reads_of_the_refused_run() {
        #[derive(Deserialize, PartialEq)]
        enum Format {
            F0,
            F1,
            F2,
            F3,
            F4,
            F5,
            F6,
            F7,
        }
        #[derive(Deserialize, PartialEq)]
        enum Version {
            Modern,
            Legacy,
        }
        macro_rules! rec {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(3), |s| {
                    if next::<Version, _>(&mut s)? == Version::Modern {
                        if next::<Format, _>(&mut s)? != Format::F7 {
                            return Err(A::Error::custom("only the latest format"));
                        }
                        next::<($p, $q), _>(&mut s)?;
                    } else {
                        next::<u16, _>(&mut s)?;
                    }
                });
            };
        }
        rec!(RecA, u8, f32);
        rec!(RecB, f32, u8);
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Holder {
            A([Format; 8]),
            B,
            C,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Doc<R> {
            pre: Holder,
            rec: R,
        }
        let (a, b) = (complete::<Doc<RecA>>(), complete::<Doc<RecB>>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
    }

    /// When turning the reads before the site loses the way (a version that reads more), the
    /// reads after it get the turns they did not have yet: the strides that put two different
    /// ends on a straight pipe.
    #[test]
    fn turns_after_losing_the_way_start_where_the_reads_after_had_none() {
        #[derive(Deserialize, PartialEq)]
        enum Version {
            A,
            B,
            C,
            D,
            E,
            F,
            G,
            H,
        }
        #[derive(Deserialize, PartialEq)]
        enum End {
            L,
            R,
            X,
        }
        #[derive(Deserialize, PartialEq)]
        enum Kind {
            Bend,
            Straight,
        }
        macro_rules! pipe {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(8), |s| {
                    if next::<Version, _>(&mut s)? == Version::H {
                        next::<Side, _>(&mut s)?;
                        next::<Side, _>(&mut s)?;
                    }
                    let kind = next::<Kind, _>(&mut s)?;
                    let ends = (next::<End, _>(&mut s)?, next::<End, _>(&mut s)?);
                    if kind == Kind::Straight {
                        if ends != (End::R, End::X) {
                            return Err(A::Error::custom("from R to X"));
                        }
                        next::<($p, $q), _>(&mut s)?;
                    } else {
                        next::<f32, _>(&mut s)?;
                    }
                });
            };
        }
        pipe!(PipeA, u8, f32);
        pipe!(PipeB, f32, u8);
        let (a, b) = (report::<PipeA>(), report::<PipeB>());
        assert!(a.text.contains("tuple2;u8;f32;") && b.text.contains("tuple2;f32;u8;"), "{}\n{}", a.text, b.text);
    }

    /// A map impl that skips a key it refuses runs out of entries (they count at the key, as in
    /// postcard) instead of looping.
    #[test]
    fn a_map_that_skips_keys_it_refuses_ends() {
        struct Lenient;
        impl<'de> Deserialize<'de> for Lenient {
            fn deserialize<De: Deserializer<'de>>(d: De) -> Result<Self, De::Error> {
                struct Vis;
                impl<'de> serde::de::Visitor<'de> for Vis {
                    type Value = Lenient;
                    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                        f.write_str("a map")
                    }
                    fn visit_map<M: serde::de::MapAccess<'de>>(self, mut m: M) -> Result<Lenient, M::Error> {
                        loop {
                            match m.next_key::<std::num::NonZeroU8>() {
                                Ok(Some(_)) => {
                                    m.next_value::<f32>()?;
                                }
                                Ok(None) => return Ok(Lenient),
                                Err(_) => continue,
                            }
                        }
                    }
                }
                d.deserialize_map(Vis)
            }
        }
        assert_eq!(complete::<Lenient>(), "map;u8;f32;");
    }

    /// Checks in a variant's content: a version-1 collider that must be a polygon shows its
    /// path (retries explore the polygon again), and checks that refuse a variant there outright,
    /// need two reads equal, or compare a state with the one before it, leave the trace complete
    /// (every path there is recorded: no false alarm).
    #[test]
    fn checks_in_a_variants_content_show_their_paths_without_false_alarms() {
        #[derive(Deserialize)]
        #[serde(try_from = "Vec<[f32; 2]>")]
        struct Polygon;
        impl TryFrom<Vec<[f32; 2]>> for Polygon {
            type Error = &'static str;
            fn try_from(v: Vec<[f32; 2]>) -> Result<Self, &'static str> {
                if v.len() < 3 { Err("a polygon needs three points") } else { Ok(Polygon) }
            }
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Hull {
            Circle(f32),
            Polygon(Polygon),
        }
        macro_rules! collider {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(3), |s| {
                    match next::<u8, _>(&mut s)? {
                        0 => {
                            next::<Hull, _>(&mut s)?;
                        }
                        1 => {
                            if !matches!(next::<Hull, _>(&mut s)?, Hull::Polygon(_)) {
                                return Err(A::Error::custom("version 1 colliders are polygons"));
                            }
                            next::<($p, $q), _>(&mut s)?;
                        }
                        _ => return Err(A::Error::custom("unknown version")),
                    }
                });
            };
        }
        collider!(CollA, u8, f32);
        collider!(CollB, f32, u8);
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Slot<C> {
            Empty,
            Full(C),
        }
        let (a, b) = (complete::<Slot<CollA>>(), complete::<Slot<CollB>>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
        #[derive(Deserialize, PartialEq, Clone, Copy)]
        enum Mode {
            Idle,
            Walk,
            Run,
            Jump,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Motion {
            Idle,
            Walk { speed: f32 },
            Run { speed: f32 },
            Jump { vy: f32 },
        }
        #[derive(Deserialize)]
        struct ControlRaw {
            motion: Motion,
            prev: Mode,
            recent: [Mode; 2],
        }
        #[derive(Deserialize)]
        #[serde(try_from = "ControlRaw")]
        struct Control;
        impl TryFrom<ControlRaw> for Control {
            type Error = &'static str;
            fn try_from(r: ControlRaw) -> Result<Self, &'static str> {
                let mode = match r.motion {
                    Motion::Idle => Mode::Idle,
                    Motion::Walk { .. } => Mode::Walk,
                    Motion::Run { .. } => Mode::Run,
                    Motion::Jump { .. } => Mode::Jump,
                };
                if r.prev == mode || r.recent[0] == r.recent[1] { Err("a state follows another") } else { Ok(Control) }
            }
        }
        complete::<Slot<Control>>();
        #[derive(Deserialize, PartialEq)]
        enum Body {
            Static,
            Dynamic,
            Kinematic,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct MoverRaw {
            kind: Body,
            speed: f32,
        }
        #[derive(Deserialize)]
        #[serde(try_from = "MoverRaw")]
        struct Mover;
        impl TryFrom<MoverRaw> for Mover {
            type Error = &'static str;
            fn try_from(r: MoverRaw) -> Result<Self, &'static str> {
                if r.kind == Body::Static { Err("a mover moves") } else { Ok(Mover) }
            }
        }
        complete::<Slot<Mover>>();
        #[derive(Deserialize, PartialEq)]
        enum Unit {
            Mm,
            Cm,
            M,
            Km,
            In,
            Ft,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Length {
            value: f32,
            unit: Unit,
        }
        #[derive(Deserialize)]
        struct SpanRaw {
            min: Length,
            max: Length,
        }
        #[derive(Deserialize)]
        #[serde(try_from = "SpanRaw")]
        struct Span;
        impl TryFrom<SpanRaw> for Span {
            type Error = &'static str;
            fn try_from(r: SpanRaw) -> Result<Self, &'static str> {
                if r.min.unit != r.max.unit { Err("one unit") } else { Ok(Span) }
            }
        }
        complete::<Slot<Span>>();
    }

    /// A retry may explore a variant again that was explored but refused under the value set
    /// it was explored with: the version-1 path (a filter that must be a band, whose bounds
    /// `ones` refuses) shows.
    #[test]
    fn retries_explore_variants_not_finished_yet() {
        #[derive(Deserialize)]
        struct BandRaw {
            low: f32,
            high: f32,
        }
        #[derive(Deserialize)]
        #[serde(try_from = "BandRaw")]
        struct Band;
        impl TryFrom<BandRaw> for Band {
            type Error = &'static str;
            fn try_from(r: BandRaw) -> Result<Self, &'static str> {
                if r.low < r.high { Ok(Band) } else { Err("low < high") }
            }
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Filter {
            None,
            Band(Band),
        }
        macro_rules! filtered {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(3), |s| {
                    match next::<u8, _>(&mut s)? {
                        0 => {
                            next::<Filter, _>(&mut s)?;
                        }
                        1 => {
                            if !matches!(next::<Filter, _>(&mut s)?, Filter::Band(_)) {
                                return Err(A::Error::custom("version 1 filters are bands"));
                            }
                            next::<($p, $q), _>(&mut s)?;
                        }
                        _ => return Err(A::Error::custom("unknown version")),
                    }
                });
            };
        }
        filtered!(FiltA, u8, f32);
        filtered!(FiltB, f32, u8);
        let (a, b) = (complete::<FiltA>(), complete::<FiltB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
    }

    /// A recursive list that must hold an element on a path only one value set (a version) or
    /// one tag variant leads to is learned although the stream gets through elsewhere.
    #[test]
    fn a_recursive_list_on_one_path_is_learned() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Menu {
            title: String,
            #[serde(deserialize_with = "non_empty_vec")]
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Item {
            label: String,
            submenu: Option<Box<Menu>>,
        }
        macro_rules! versioned {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(3), |s| {
                    match next::<u8, _>(&mut s)? {
                        0 => {
                            next::<f32, _>(&mut s)?;
                        }
                        1 => {
                            next::<($p, $q), _>(&mut s)?;
                            next::<Menu, _>(&mut s)?;
                        }
                        _ => return Err(A::Error::custom("unknown version")),
                    }
                });
            };
        }
        versioned!(VerA, u8, f32);
        versioned!(VerB, f32, u8);
        #[derive(Deserialize, PartialEq)]
        enum Widget {
            Plain,
            Menu,
        }
        macro_rules! tagged {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(3), |s| {
                    if next::<Widget, _>(&mut s)? == Widget::Plain {
                        next::<f32, _>(&mut s)?;
                    } else {
                        next::<($p, $q), _>(&mut s)?;
                        next::<Menu, _>(&mut s)?;
                    }
                });
            };
        }
        tagged!(TagA, u8, f32);
        tagged!(TagB, f32, u8);
        let (a, b) = (complete::<VerA>(), complete::<VerB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
        let (a, b) = (complete::<TagA>(), complete::<TagB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
    }

    /// The list a tag variant needs to hold an element is learned when its turns are used up,
    /// even while another stream tries the same list for its own refusals (a `NonZeroU32` in
    /// an unrelated recursive tree refuses the zeros value set).
    #[test]
    fn a_list_learned_at_a_site_stays_learned_while_another_stream_tries_it() {
        use std::num::NonZeroU32;
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Menu {
            title: String,
            #[serde(deserialize_with = "non_empty_vec")]
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Item {
            label: String,
            submenu: Option<Box<Menu>>,
        }
        #[derive(Deserialize, PartialEq)]
        #[allow(dead_code)]
        enum Widget {
            Plain,
            Menu,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Tree {
            items: Vec<Tree>,
            weight: NonZeroU32,
        }
        macro_rules! tagged {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(4), |s| {
                    if next::<u8, _>(&mut s)? == 1 && next::<Widget, _>(&mut s)? == Widget::Menu {
                        next::<($p, $q), _>(&mut s)?;
                        next::<Menu, _>(&mut s)?;
                    } else {
                        next::<f32, _>(&mut s)?;
                    }
                });
            };
        }
        tagged!(TagA, u8, f32);
        tagged!(TagB, f32, u8);
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Panel<V, T> {
            v: V,
            tree: T,
            more: [Widget; 2],
        }
        let (a, b) = (complete::<Panel<TagA, Tree>>(), complete::<Panel<TagB, Tree>>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
    }

    /// A version the impl refuses outright (refused at every turn) learns nothing about the
    /// recursive tree read before it: the trace completes, with both supported versions.
    #[test]
    fn an_unsupported_version_learns_nothing_about_a_tree_before_it() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Kind {
            A,
            B(u8),
            C { x: f32, y: u8 },
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Tree {
            next: Option<Box<Tree>>,
            kids: Vec<Tree>,
            k: Kind,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Version {
            V0,
            V1,
            V2,
        }
        macro_rules! versioned {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(2), |s| {
                    match next::<Version, _>(&mut s)? {
                        Version::V0 => {
                            next::<f32, _>(&mut s)?;
                        }
                        Version::V1 => {
                            next::<($p, $q), _>(&mut s)?;
                        }
                        Version::V2 => return Err(A::Error::custom("version 2 is not supported")),
                    }
                });
            };
        }
        versioned!(VerA, u8, f32);
        versioned!(VerB, f32, u8);
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Doc<T, V> {
            tree: T,
            v: V,
        }
        let (a, b) = (complete::<Doc<Tree, VerA>>(), complete::<Doc<Tree, VerB>>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
    }

    /// A check before the site (`from != to`) refuses the turns that move the reads before it
    /// in lockstep; the reads after it still get those turns (a straight pipe needs two equal
    /// ends), so the path behind them is read.
    #[test]
    fn a_check_before_the_site_leaves_the_reads_after_it_their_turns() {
        #[derive(Deserialize, PartialEq)]
        enum Kind {
            Bend,
            Straight,
        }
        #[derive(Deserialize, PartialEq)]
        #[allow(dead_code)]
        enum End {
            L,
            R,
            X,
            Y,
        }
        macro_rules! pipe {
            ($t:ident, $e:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(6), |s| {
                    let (from, to) = (next::<Side, _>(&mut s)?, next::<Side, _>(&mut s)?);
                    if from == to {
                        return Err(A::Error::custom("a pipe joins two different sides"));
                    }
                    let straight = next::<Kind, _>(&mut s)? == Kind::Straight;
                    let (a, b) = (next::<End, _>(&mut s)?, next::<End, _>(&mut s)?);
                    if straight {
                        if a != End::$e || b != End::$e {
                            return Err(A::Error::custom("a straight pipe has two equal ends"));
                        }
                        next::<($p, $q), _>(&mut s)?;
                    } else {
                        next::<f32, _>(&mut s)?;
                    }
                });
            };
        }
        pipe!(XPipeA, X, u8, f32);
        pipe!(XPipeB, X, f32, u8);
        pipe!(YPipeA, Y, u8, f32);
        pipe!(YPipeB, Y, f32, u8);
        let (a, b) = (complete::<XPipeA>(), complete::<XPipeB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
        let (a, b) = (complete::<YPipeA>(), complete::<YPipeB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
    }

    /// A path only one value set leads to (a version, a flag) whose checks need two recursive
    /// containers to hold elements (a list and an option below it, two nested lists) learns
    /// them together, although the stream gets through elsewhere.
    #[test]
    fn containers_a_path_needs_together_are_learned_together() {
        #[derive(Deserialize)]
        struct BarRaw {
            items: Vec<BarItem>,
        }
        #[derive(Deserialize)]
        struct BarItem {
            action: Option<String>,
            submenu: Option<Box<Bar>>,
        }
        #[derive(Deserialize)]
        #[serde(try_from = "BarRaw")]
        struct Bar;
        impl TryFrom<BarRaw> for Bar {
            type Error = &'static str;
            fn try_from(r: BarRaw) -> Result<Self, &'static str> {
                let idle = r.items.iter().any(|i| i.action.is_none() && i.submenu.is_none());
                if r.items.is_empty() || idle { Err("every item does something") } else { Ok(Bar) }
            }
        }
        macro_rules! versioned {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(3), |s| {
                    match next::<u8, _>(&mut s)? {
                        0 => {
                            next::<f32, _>(&mut s)?;
                        }
                        1 => {
                            next::<($p, $q), _>(&mut s)?;
                            next::<Bar, _>(&mut s)?;
                        }
                        _ => return Err(A::Error::custom("unknown version")),
                    }
                });
            };
        }
        versioned!(VerA, u8, f32);
        versioned!(VerB, f32, u8);
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Menu {
            title: String,
            #[serde(deserialize_with = "non_empty_vec")]
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Item {
            label: String,
            #[serde(deserialize_with = "non_empty_vec")]
            groups: Vec<Group>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Group {
            submenu: Option<Box<Menu>>,
        }
        macro_rules! flagged {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(3), |s| {
                    if next::<bool, _>(&mut s)? {
                        next::<Menu, _>(&mut s)?;
                        next::<($p, $q), _>(&mut s)?;
                    } else {
                        next::<f32, _>(&mut s)?;
                    }
                });
            };
        }
        flagged!(FlagA, u8, f32);
        flagged!(FlagB, f32, u8);
        let (a, b) = (complete::<VerA>(), complete::<VerB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
        let (a, b) = (complete::<FlagA>(), complete::<FlagB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
    }

    /// A list on a version path that must hold a nested element, while another stream (a
    /// `NonZeroU32` beside the same list) tries that list for its own refusals and drops it:
    /// the path is read, and the stream beside it traces as with a plain `u32`. (The trial is
    /// decided either by dropping it when the stream is refused again with nothing closing, or
    /// by keeping it when nothing is left to decide it; either alone passes.)
    #[test]
    fn a_list_tried_and_dropped_elsewhere_hides_no_path() {
        use std::num::NonZeroU32;
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Menu {
            title: String,
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Item {
            label: String,
            submenu: Option<Box<Menu>>,
        }
        fn nested(m: &Menu) -> bool {
            m.items.iter().any(|i| i.submenu.as_ref().is_some_and(|s| !s.items.is_empty()))
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Weighted<N> {
            items: Vec<Item>,
            w: N,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Slot<T> {
            Empty,
            Full(T),
        }
        macro_rules! versioned {
            ($t:ident, $n:ty, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(4), |s| {
                    next::<Slot<Weighted<$n>>, _>(&mut s)?;
                    if next::<u8, _>(&mut s)? == 1 {
                        if !nested(&next::<Menu, _>(&mut s)?) {
                            return Err(A::Error::custom("version 1 needs a submenu with items"));
                        }
                        next::<($p, $q), _>(&mut s)?;
                    } else {
                        next::<f32, _>(&mut s)?;
                    }
                });
            };
        }
        versioned!(NzA, NonZeroU32, u8, f32);
        versioned!(NzB, NonZeroU32, f32, u8);
        versioned!(PlainA, u32, u8, f32);
        let (a, b) = (complete::<NzA>(), complete::<NzB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
        assert_eq!(a, complete::<PlainA>());
    }

    /// A check after the site on the reads before it (an elbow turns a corner) refuses the
    /// turns that move those reads; a tag variant that needs a pair after the site (a valve is
    /// flanged at both ends) still gets those turns with the reads before it on the route.
    #[test]
    fn turns_refused_for_the_reads_before_the_site_run_again() {
        #[derive(Deserialize, PartialEq)]
        enum Part {
            Plain,
            Valve,
        }
        #[derive(Deserialize, PartialEq)]
        #[allow(dead_code)]
        enum Fitting {
            Flange,
            Thread,
            Weld,
            Clamp,
        }
        macro_rules! joint {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(6), |s| {
                    let (inlet, outlet) = (next::<Side, _>(&mut s)?, next::<Side, _>(&mut s)?);
                    if inlet == outlet {
                        return Err(A::Error::custom("inlet and outlet are on different sides"));
                    }
                    let valve = next::<Part, _>(&mut s)? == Part::Valve;
                    let (a, b) = (next::<Fitting, _>(&mut s)?, next::<Fitting, _>(&mut s)?);
                    if valve {
                        if a != Fitting::Flange || b != Fitting::Flange {
                            return Err(A::Error::custom("a valve is flanged at both ends"));
                        }
                        next::<($p, $q), _>(&mut s)?;
                    } else {
                        next::<f32, _>(&mut s)?;
                    }
                    if opposite(&inlet, &outlet) {
                        return Err(A::Error::custom("an elbow joint turns a corner"));
                    }
                });
            };
        }
        joint!(JointA, u8, f32);
        joint!(JointB, f32, u8);
        let (a, b) = (complete::<JointA>(), complete::<JointB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
    }

    /// A tag variant whose check is on a recursive tree read before the tag (a nested widget
    /// needs a submenu with items) is taken: the tree's list is tried at the site and kept.
    #[test]
    fn a_tag_that_needs_a_tree_read_before_it_learns_its_list() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Menu {
            title: String,
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Item {
            label: String,
            submenu: Option<Box<Menu>>,
        }
        fn nested(m: &Menu) -> bool {
            m.items.iter().any(|i| i.submenu.as_ref().is_some_and(|s| !s.items.is_empty()))
        }
        #[derive(Deserialize, PartialEq)]
        enum Widget {
            Plain,
            Nested,
        }
        macro_rules! tree_then_tag {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(3), |s| {
                    let m = next::<Menu, _>(&mut s)?;
                    if next::<Widget, _>(&mut s)? == Widget::Nested {
                        if !nested(&m) {
                            return Err(A::Error::custom("a nested widget needs a submenu with items"));
                        }
                        next::<($p, $q), _>(&mut s)?;
                    } else {
                        next::<f32, _>(&mut s)?;
                    }
                });
            };
        }
        tree_then_tag!(TagA, u8, f32);
        tree_then_tag!(TagB, f32, u8);
        let (a, b) = (complete::<TagA>(), complete::<TagB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
    }

    /// A version path that needs a nested list and two reads in a particular relation (a pipe's
    /// inlet and outlet apart, or both ends facing the same way, read before or after the
    /// list): with the list on trial, the refused value set gets every retry again, so the
    /// combination is found and the path is read.
    #[test]
    fn a_version_path_that_needs_a_list_and_a_combination_is_read() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Menu {
            title: String,
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Item {
            label: String,
            submenu: Option<Box<Menu>>,
        }
        fn nested(m: &Menu) -> bool {
            m.items.iter().any(|i| i.submenu.as_ref().is_some_and(|s| !s.items.is_empty()))
        }
        macro_rules! pipe {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(5), |s| {
                    let (a, b) = (next::<Side, _>(&mut s)?, next::<Side, _>(&mut s)?);
                    if next::<u8, _>(&mut s)? == 1 {
                        if !nested(&next::<Menu, _>(&mut s)?) {
                            return Err(A::Error::custom("version 1 needs a submenu with items"));
                        }
                        if a == b {
                            return Err(A::Error::custom("version 1 joins two different sides"));
                        }
                        next::<($p, $q), _>(&mut s)?;
                    } else {
                        next::<f32, _>(&mut s)?;
                    }
                });
            };
        }
        macro_rules! ends {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(5), |s| {
                    if next::<u8, _>(&mut s)? == 1 {
                        if !nested(&next::<Menu, _>(&mut s)?) {
                            return Err(A::Error::custom("version 1 needs a submenu with items"));
                        }
                        if next::<Side, _>(&mut s)? != next::<Side, _>(&mut s)? {
                            return Err(A::Error::custom("version 1 ends face the same way"));
                        }
                        next::<($p, $q), _>(&mut s)?;
                    } else {
                        next::<f32, _>(&mut s)?;
                    }
                });
            };
        }
        pipe!(PipeA, u8, f32);
        pipe!(PipeB, f32, u8);
        ends!(EndsA, u8, f32);
        ends!(EndsB, f32, u8);
        for (a, b) in [(complete::<PipeA>(), complete::<PipeB>()), (complete::<EndsA>(), complete::<EndsB>())] {
            assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
        }
    }

    /// A list tried at a site that also closes after it in the refused turns (an unsupported
    /// widget reads a second tree when the first is deep) is learned for good once: the turns
    /// do not start again at every give-up, and the variant is failed.
    #[test]
    fn a_list_tried_at_a_site_and_closed_after_it_is_learned_once() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Node {
            kids: Vec<Node>,
            next: Option<Box<Node>>,
        }
        fn deep(n: &Node) -> bool {
            n.kids.first().is_some_and(|k| k.next.as_ref().is_some_and(|n| !n.kids.is_empty()))
        }
        #[derive(Deserialize, PartialEq)]
        enum Widget {
            Plain,
            Nested,
        }
        macro_rules! deep_tag {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(3), |s| {
                    let n = next::<Node, _>(&mut s)?;
                    if next::<Widget, _>(&mut s)? == Widget::Nested {
                        if deep(&n) {
                            next::<Node, _>(&mut s)?;
                        }
                        return Err(A::Error::custom("nested widgets are not supported"));
                    }
                    next::<($p, $q), _>(&mut s)?;
                });
            };
        }
        deep_tag!(DeepA, u8, f32);
        deep_tag!(DeepB, f32, u8);
        for (a, b) in [(report::<DeepA>(), report::<DeepB>()), (report::<Vec<DeepA>>(), report::<Vec<DeepB>>())] {
            assert!(a.complete && b.complete && a.runs < 100, "{} runs: {}", a.runs, a.text);
            assert!(a.text.contains("tuple2;u8;f32;") && b.text.contains("tuple2;f32;u8;"), "{}\n{}", a.text, b.text);
        }
    }

    /// A variant refused for a reason that has nothing to do with the tree read before its site
    /// (clamps are not allowed; only plain parts are supported) costs a few runs more than
    /// without the tree: a list tried there and dropped fails the variant at every other read
    /// of its type, and the turns refused after the site do not run again during the trial.
    #[test]
    fn a_tree_before_a_site_adds_few_runs_to_a_variant_refused_for_another_reason() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Kind {
            A,
            B(f32),
            C(u8, u8),
        }
        #[derive(Deserialize, PartialEq, Clone, Copy)]
        enum Fit {
            Flange,
            Thread,
            Weld,
            Clamp,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Menu {
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Item {
            kind: Kind,
            submenu: Option<Box<Menu>>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct FitRaw {
            menu: Menu,
            fits: [Fit; 6],
        }
        #[derive(Deserialize)]
        #[serde(try_from = "FitRaw")]
        struct Fitted;
        impl TryFrom<FitRaw> for Fitted {
            type Error = &'static str;
            fn try_from(r: FitRaw) -> Result<Self, &'static str> {
                if r.fits.contains(&Fit::Clamp) { Err("clamps are not allowed") } else { Ok(Fitted) }
            }
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Hold<T> {
            s: T,
        }
        let r = report::<Hold<Fitted>>();
        assert!(r.complete && r.runs < 250, "{} runs: {}", r.runs, r.text);

        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Node {
            kids: Vec<Node>,
            next: Option<Box<Node>>,
        }
        #[derive(Deserialize, PartialEq)]
        #[allow(dead_code)]
        enum Part {
            Plain,
            Valve,
            Pump,
            Meter,
            Filter,
            Heater,
            Mixer,
            Trap,
        }
        struct Joint;
        seq_impl!(Joint, deserialize_tuple(8), |s| {
            next::<Node, _>(&mut s)?;
            let (i, o) = (next::<Side, _>(&mut s)?, next::<Side, _>(&mut s)?);
            if i == o && i == Side::N {
                return Err(A::Error::custom("no loop on the north side"));
            }
            let plain = next::<Part, _>(&mut s)? == Part::Plain;
            next::<(Fit, Fit), _>(&mut s)?;
            if !plain {
                return Err(A::Error::custom("only plain parts are supported"));
            }
            next::<(u8, f32), _>(&mut s)?;
        });
        let r = report::<Joint>();
        assert!(r.complete && r.runs < 1800, "{} runs: {}", r.runs, r.text);
    }

    /// A tag variant refused at every turn under one value set (a kind that needs a weight that
    /// is not zero) after a tree that holds the tag's own enum type: the tree's list tried at
    /// the site unrolls the tree one level more, so an enum read inside it takes the site's
    /// place. Such a run went elsewhere: the trial is dropped, not kept, and the trace is
    /// complete and the same as for an equivalent type.
    #[test]
    fn a_read_inside_a_tree_does_not_take_the_place_of_the_site() {
        use std::num::NonZeroU32;
        #[derive(Deserialize, PartialEq)]
        enum Kind {
            A,
            B,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Menu {
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Item {
            kind: Kind,
            submenu: Option<Box<Menu>>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Mode {
            X,
            Y(u8),
            Z(f32, f32),
        }
        macro_rules! tagged {
            ($t:ident, $n:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(4), |s| {
                    next::<Menu, _>(&mut s)?;
                    if next::<Kind, _>(&mut s)? == Kind::B {
                        next::<$n, _>(&mut s)?;
                    } else {
                        next::<f32, _>(&mut s)?;
                    }
                    next::<Mode, _>(&mut s)?;
                });
            };
        }
        tagged!(TagNz, NonZeroU32);
        tagged!(TagPlain, u32);
        assert_eq!(complete::<TagNz>(), complete::<TagPlain>());
        assert_eq!(complete::<[TagNz; 4]>(), complete::<[TagPlain; 4]>());
    }

    /// A check that compares the values held in a list that must not be empty with one after it
    /// (every clip starts before the timeline ends): no run where the list closed got through,
    /// so the values after it opened again go on from those it holds, and the fields after it
    /// are read.
    #[test]
    fn values_after_a_list_that_must_hold_something_go_on_from_its_own() {
        #[derive(Deserialize)]
        struct TimelineRaw {
            #[serde(deserialize_with = "non_empty_vec")]
            clips: Vec<Clip>,
            length: f32,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Clip {
            start: f32,
            nested: Option<Box<Timeline>>,
        }
        #[derive(Deserialize)]
        #[serde(try_from = "TimelineRaw")]
        struct Timeline;
        impl TryFrom<TimelineRaw> for Timeline {
            type Error = &'static str;
            fn try_from(r: TimelineRaw) -> Result<Self, &'static str> {
                if r.clips.iter().all(|c| c.start < r.length) { Ok(Timeline) } else { Err("a clip starts after the end") }
            }
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Track<P, Q> {
            timeline: Timeline,
            p: P,
            q: Q,
        }
        let (a, b) = (complete::<Track<u8, f32>>(), complete::<Track<f32, u8>>());
        assert!(a.ends_with(";u8;f32;") && b.ends_with(";f32;u8;"), "{a}\n{b}");
    }

    /// A tag path that needs a nested menu, beside a variant's content that reads the same menu
    /// list and is refused under one value set for its own reason (a weight that must not be
    /// zero): that stream tries the list, the main stream's runs to the site are held while it
    /// does, and when it is dropped they have not used up the site: the path is read.
    #[test]
    fn runs_held_for_another_streams_trial_do_not_use_up_a_site() {
        use std::num::NonZeroU32;
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Menu {
            title: String,
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Item {
            label: String,
            submenu: Option<Box<Menu>>,
        }
        fn nested(m: &Menu) -> bool {
            m.items.iter().any(|i| i.submenu.as_ref().is_some_and(|s| !s.items.is_empty()))
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Weighted<N> {
            items: Vec<Item>,
            w: N,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Slot<T> {
            Empty,
            Full(T),
        }
        macro_rules! side_first {
            ($t:ident, $p:ty, $q:ty, $n:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(4), |s| {
                    if next::<Side, _>(&mut s)? == Side::S {
                        if !nested(&next::<Menu, _>(&mut s)?) {
                            return Err(A::Error::custom("the south side needs a submenu with items"));
                        }
                        next::<($p, $q), _>(&mut s)?;
                    } else {
                        next::<f32, _>(&mut s)?;
                    }
                    next::<Slot<Weighted<$n>>, _>(&mut s)?;
                });
            };
        }
        side_first!(NzA, u8, f32, NonZeroU32);
        side_first!(NzB, f32, u8, NonZeroU32);
        side_first!(PlainA, u8, f32, u32);
        let (a, b) = (complete::<NzA>(), complete::<NzB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
        assert_eq!(a, complete::<PlainA>());
    }

    /// A variant refused at every turn by a check (only the west side is open) after a tree, in
    /// every cell of a row: the tree's list is tried at the first site only (the variant gets
    /// one turn at the others) and trying it reads no other stream again, so the cells cost
    /// few runs each.
    #[test]
    fn a_list_is_tried_once_for_a_variant_refused_in_every_cell() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Node {
            kids: Vec<Node>,
            next: Option<Box<Node>>,
        }
        macro_rules! cell {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(4), |s| {
                    if next::<bool, _>(&mut s)? {
                        next::<Node, _>(&mut s)?;
                        if next::<Side, _>(&mut s)? != Side::W {
                            return Err(A::Error::custom("only the west side is open"));
                        }
                        next::<($p, $q), _>(&mut s)?;
                    } else {
                        next::<f32, _>(&mut s)?;
                    }
                });
            };
        }
        cell!(CellA, u8, f32);
        cell!(CellB, f32, u8);
        let (a, b) = (report::<[CellA; 32]>(), report::<[CellB; 32]>());
        assert!(
            a.complete && b.complete && a.text.contains("tuple2;u8;f32;") && b.text.contains("tuple2;f32;u8;"),
            "{}\n{}",
            a.text,
            b.text
        );
        assert!(a.runs < 200, "{} runs", a.runs);
    }

    /// A tag path that needs a nested menu and two sides that differ, with a field after it that
    /// must not be zero: the run that put the menu list on trial at the site was refused at the
    /// site, before the sides, so the turns are sized again by the first run that gets past it,
    /// and the sides get their turns.
    #[test]
    fn turns_with_a_list_tried_at_a_site_are_sized_by_a_run_that_gets_past_it() {
        use std::num::NonZeroU32;
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Menu {
            title: String,
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Item {
            label: String,
            submenu: Option<Box<Menu>>,
        }
        fn nested(m: &Menu) -> bool {
            m.items.iter().any(|i| i.submenu.as_ref().is_some_and(|s| !s.items.is_empty()))
        }
        macro_rules! pipe {
            ($t:ident, $p:ty, $q:ty, $n:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(6), |s| {
                    let m = next::<Menu, _>(&mut s)?;
                    if next::<Side, _>(&mut s)? == Side::S {
                        if !nested(&m) {
                            return Err(A::Error::custom("the south side needs a submenu with items"));
                        }
                        if next::<Side, _>(&mut s)? == next::<Side, _>(&mut s)? {
                            return Err(A::Error::custom("inlet and outlet are on different sides"));
                        }
                        next::<($p, $q), _>(&mut s)?;
                    } else {
                        next::<f32, _>(&mut s)?;
                    }
                    next::<$n, _>(&mut s)?;
                });
            };
        }
        pipe!(NzA, u8, f32, NonZeroU32);
        pipe!(NzB, f32, u8, NonZeroU32);
        pipe!(PlainA, u8, f32, u32);
        let (a, b) = (complete::<NzA>(), complete::<NzB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
        assert_eq!(a, complete::<PlainA>());
    }

    /// A path only a tag or a flag leads to reads a timeline whose clips must start before it
    /// ends (a list that must hold something, compared with a value after it): no run where the
    /// list closed got through, so once it is learned (at the tag's site, or by the stream for
    /// the flag) the values after it go on from those it holds, and the path is read.
    #[test]
    fn a_list_on_one_path_compared_with_a_value_after_it_is_read() {
        #[derive(Deserialize, PartialEq)]
        enum Kind {
            A,
            B,
        }
        #[derive(Deserialize)]
        struct TimelineRaw {
            #[serde(deserialize_with = "non_empty_vec")]
            clips: Vec<Clip>,
            length: f32,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Clip {
            start: f32,
            nested: Option<Box<Timeline>>,
        }
        #[derive(Deserialize)]
        #[serde(try_from = "TimelineRaw")]
        struct Timeline;
        impl TryFrom<TimelineRaw> for Timeline {
            type Error = &'static str;
            fn try_from(r: TimelineRaw) -> Result<Self, &'static str> {
                if r.clips.iter().all(|c| c.start < r.length) { Ok(Timeline) } else { Err("a clip starts after the end") }
            }
        }
        macro_rules! on_path {
            ($t:ident, $tagged:expr, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(3), |s| {
                    if $tagged(&mut s)? {
                        next::<Timeline, _>(&mut s)?;
                        next::<($p, $q), _>(&mut s)?;
                    } else {
                        next::<f32, _>(&mut s)?;
                    }
                });
            };
        }
        fn tag<'de, S: serde::de::SeqAccess<'de>>(s: &mut S) -> Result<bool, S::Error> {
            Ok(next::<Kind, _>(s)? == Kind::B)
        }
        fn flag<'de, S: serde::de::SeqAccess<'de>>(s: &mut S) -> Result<bool, S::Error> {
            next::<bool, _>(s)
        }
        on_path!(TagA, tag, u8, f32);
        on_path!(TagB, tag, f32, u8);
        on_path!(FlagA, flag, u8, f32);
        on_path!(FlagB, flag, f32, u8);
        for (a, b) in [(complete::<TagA>(), complete::<TagB>()), (complete::<FlagA>(), complete::<FlagB>())] {
            assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
        }
    }

    /// A tag variant refused at the site in its first place (not supported first), which a deep
    /// tree makes read further: the tree's list is tried there and the turns are sized again,
    /// but dropping the trial fails the variant with the turns it had before, so at its second
    /// place it still gets every turn and the pair of sides it needs there is found.
    #[test]
    fn turns_sized_under_a_dropped_site_trial_go_with_it() {
        #[derive(Deserialize, PartialEq)]
        enum Kind {
            A,
            B,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Node {
            kids: Vec<Node>,
            next: Option<Box<Node>>,
        }
        fn deep(n: &Node) -> bool {
            n.kids.first().is_some_and(|k| k.next.as_ref().is_some_and(|n| !n.kids.is_empty()))
        }
        macro_rules! second {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(8), |s| {
                    let n = next::<Node, _>(&mut s)?;
                    if next::<Kind, _>(&mut s)? == Kind::B {
                        if deep(&n) {
                            next::<Side, _>(&mut s)?;
                            next::<Side, _>(&mut s)?;
                        }
                        return Err(A::Error::custom("B is not supported first"));
                    }
                    next::<f32, _>(&mut s)?;
                    if next::<Kind, _>(&mut s)? == Kind::B {
                        if (next::<Side, _>(&mut s)?, next::<Side, _>(&mut s)?) != (Side::W, Side::N) {
                            return Err(A::Error::custom("inlet west, outlet north"));
                        }
                        next::<($p, $q), _>(&mut s)?;
                    } else {
                        next::<f32, _>(&mut s)?;
                    }
                });
            };
        }
        second!(SecondA, u8, f32);
        second!(SecondB, f32, u8);
        let (a, b) = (complete::<SecondA>(), complete::<SecondB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
    }

    /// A tag variant that is never supported, read after a tree that makes it read a menu when
    /// deep: the menu's list, closed after the site only while the tree's list is on trial
    /// there, is tried with it and dropped with it, so a later menu read on the other path
    /// does not unroll it and the type traces as one that refuses the variant at once.
    #[test]
    fn a_list_learned_under_a_site_trial_is_dropped_with_it() {
        #[derive(Deserialize, PartialEq)]
        enum Kind {
            A,
            B,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Node {
            kids: Vec<Node>,
            next: Option<Box<Node>>,
        }
        fn deep(n: &Node) -> bool {
            n.kids.first().is_some_and(|k| k.next.as_ref().is_some_and(|n| !n.kids.is_empty()))
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Menu {
            title: String,
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Item {
            label: String,
            submenu: Option<Box<Menu>>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Mode {
            X,
            Y(u8),
            Z(f32, f32),
        }
        macro_rules! unsupported {
            ($t:ident, $deep:expr) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(4), |s| {
                    let n = next::<Node, _>(&mut s)?;
                    if next::<Kind, _>(&mut s)? == Kind::B {
                        if $deep && deep(&n) {
                            next::<Menu, _>(&mut s)?;
                        }
                        return Err(A::Error::custom("B is not supported"));
                    }
                    next::<Menu, _>(&mut s)?;
                    next::<Mode, _>(&mut s)?;
                });
            };
        }
        unsupported!(Deep, true);
        unsupported!(Flat, false);
        assert_eq!(complete::<Deep>(), complete::<Flat>());
    }

    /// A tag path that needs a nested menu and two sides that differ, with a field after it that
    /// must not be zero: the list a trial of the main stream dropped is learned at the site, by
    /// a run refused before the sides, so the turns are sized again by the first run that gets
    /// past it, and the sides get their turns.
    #[test]
    fn turns_after_a_list_learned_at_a_site_are_sized_by_a_run_that_gets_past_it() {
        use std::num::NonZeroU32;
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Menu {
            title: String,
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Item {
            label: String,
            submenu: Option<Box<Menu>>,
        }
        fn nested(m: &Menu) -> bool {
            m.items.iter().any(|i| i.submenu.as_ref().is_some_and(|s| !s.items.is_empty()))
        }
        macro_rules! east {
            ($t:ident, $p:ty, $q:ty, $n:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(8), |s| {
                    let east = !next::<bool, _>(&mut s)? && next::<Side, _>(&mut s)? == Side::E;
                    if east {
                        if !nested(&next::<Menu, _>(&mut s)?) {
                            return Err(A::Error::custom("the east side needs a submenu with items"));
                        }
                        if next::<Side, _>(&mut s)? == next::<Side, _>(&mut s)? {
                            return Err(A::Error::custom("inlet and outlet are on different sides"));
                        }
                        next::<($p, $q), _>(&mut s)?;
                    } else {
                        next::<f32, _>(&mut s)?;
                    }
                    next::<$n, _>(&mut s)?;
                });
            };
        }
        east!(NzA, u8, f32, NonZeroU32);
        east!(NzB, f32, u8, NonZeroU32);
        east!(PlainA, u8, f32, u32);
        let (a, b) = (complete::<NzA>(), complete::<NzB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
        assert_eq!(a, complete::<PlainA>());
    }

    /// A tag path whose check is on a tree read after it, with a field after the tree that must
    /// not be zero: the list a trial of the main stream dropped is learned at the site under
    /// another value set, and the main stream is read again under each value set with it, so
    /// the other path's record unrolls it too and the type traces as one with a plain field.
    #[test]
    fn a_list_learned_at_a_site_is_read_on_the_other_paths_too() {
        use std::num::NonZeroU32;
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Kind {
            A,
            B(f32),
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Menu {
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Item {
            kind: Kind,
            sub: Option<Box<Menu>>,
        }
        fn nested(m: &Menu) -> bool {
            m.items.iter().any(|i| i.sub.as_ref().is_some_and(|s| !s.items.is_empty()))
        }
        macro_rules! east_tree {
            ($t:ident, $p:ty, $q:ty, $n:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(8), |s| {
                    let east = next::<bool, _>(&mut s)? && next::<Side, _>(&mut s)? == Side::E;
                    if east {
                        next::<($p, $q), _>(&mut s)?;
                    } else {
                        next::<f32, _>(&mut s)?;
                    }
                    if !nested(&next::<Menu, _>(&mut s)?) && east {
                        return Err(A::Error::custom("the east side needs a submenu with items"));
                    }
                    next::<$n, _>(&mut s)?;
                });
            };
        }
        east_tree!(NzA, u8, f32, NonZeroU32);
        east_tree!(NzB, f32, u8, NonZeroU32);
        east_tree!(PlainA, u8, f32, u32);
        let (a, b) = (complete::<NzA>(), complete::<NzB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
        assert_eq!(a, complete::<PlainA>());
    }

    /// A tag (or a flag) read before a timeline whose clips must all start before its length,
    /// on the path that reads the fields that differ: the values after the timeline opened
    /// again are read on from those inside it, the check passes on that path, and the fields
    /// on it are read.
    #[test]
    fn a_check_on_a_list_after_a_tag_lets_the_path_after_it_be_read() {
        #[derive(Deserialize, PartialEq)]
        #[allow(dead_code)]
        enum Kind {
            A,
            B,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Timeline {
            clips: Vec<Clip>,
            length: f32,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Clip {
            start: f32,
            nested: Option<Box<Timeline>>,
        }
        fn fits(t: &Timeline) -> bool {
            !t.clips.is_empty() && t.clips.iter().all(|c| c.start < t.length && c.nested.as_deref().is_none_or(fits))
        }
        macro_rules! clips {
            ($t:ident, $tag:ty, $on:expr, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(4), |s| {
                    let on = $on(next::<$tag, _>(&mut s)?);
                    let t = next::<Timeline, _>(&mut s)?;
                    if on {
                        if !fits(&t) {
                            return Err(A::Error::custom("every clip starts before the timeline ends"));
                        }
                        next::<($p, $q), _>(&mut s)?;
                    } else {
                        next::<f32, _>(&mut s)?;
                    }
                });
            };
        }
        clips!(TagA, Kind, |k| k == Kind::B, u8, f32);
        clips!(TagB, Kind, |k| k == Kind::B, f32, u8);
        clips!(FlagA, bool, |f| f, u8, f32);
        clips!(FlagB, bool, |f| f, f32, u8);
        for (a, b) in [(complete::<TagA>(), complete::<TagB>()), (complete::<FlagA>(), complete::<FlagB>())] {
            assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
        }
    }

    /// A tag path that needs two given sides, a nested menu and a five-variant enum after them:
    /// the turns sized by a run refused after the site keep their size when the menu's list is
    /// learned there, so the sides still get the turns that pair them.
    #[test]
    fn turns_sized_after_the_site_keep_their_size_when_a_list_is_learned_there() {
        #[derive(Deserialize, PartialEq)]
        #[allow(dead_code)]
        enum Kind {
            A,
            B,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        enum Five {
            P,
            Q,
            R,
            S,
            T,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Menu {
            title: String,
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Item {
            label: String,
            submenu: Option<Box<Menu>>,
        }
        fn nested(m: &Menu) -> bool {
            m.items.iter().any(|i| i.submenu.as_ref().is_some_and(|s| !s.items.is_empty()))
        }
        macro_rules! pair {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(8), |s| {
                    if next::<Kind, _>(&mut s)? == Kind::B {
                        let (a, b) = (next::<Side, _>(&mut s)?, next::<Side, _>(&mut s)?);
                        if !nested(&next::<Menu, _>(&mut s)?) {
                            return Err(A::Error::custom("needs a submenu with items"));
                        }
                        next::<Five, _>(&mut s)?;
                        if (a, b) != (Side::W, Side::N) {
                            return Err(A::Error::custom("inlet west, outlet north"));
                        }
                        next::<($p, $q), _>(&mut s)?;
                    } else {
                        next::<f32, _>(&mut s)?;
                    }
                });
            };
        }
        pair!(PairA, u8, f32);
        pair!(PairB, f32, u8);
        let (a, b) = (complete::<PairA>(), complete::<PairB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
    }

    /// A menu that must not nest under one value set, and a tag path after it that needs a
    /// nested one under the others: the list learned at the site retakes the first reads
    /// without leaving them for a trace that ends first, and the trace completes with the
    /// fields on that path.
    #[test]
    fn first_reads_taken_again_after_a_list_is_learned_do_not_cut_the_trace() {
        #[derive(Deserialize, PartialEq)]
        #[allow(dead_code)]
        enum Kind {
            A,
            B,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Menu {
            title: String,
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Item {
            label: String,
            submenu: Option<Box<Menu>>,
        }
        fn nested(m: &Menu) -> bool {
            m.items.iter().any(|i| i.submenu.as_ref().is_some_and(|s| !s.items.is_empty()))
        }
        fn depth(m: &Menu) -> usize {
            if m.items.is_empty() { 0 } else { 1 + m.items.iter().map(|i| i.submenu.as_deref().map_or(0, depth)).max().unwrap_or(0) }
        }
        macro_rules! tier {
            ($t:ident, $p:ty, $q:ty) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(6), |s| {
                    let tier = next::<u8, _>(&mut s)?;
                    if tier == 1 && depth(&next::<Menu, _>(&mut s)?) > 1 {
                        return Err(A::Error::custom("tier 1 menus do not nest"));
                    } else if tier != 1 {
                        next::<Menu, _>(&mut s)?;
                    }
                    if next::<Kind, _>(&mut s)? == Kind::B {
                        if tier > 1 && !nested(&next::<Menu, _>(&mut s)?) {
                            return Err(A::Error::custom("needs a submenu with items"));
                        } else if tier <= 1 {
                            next::<Menu, _>(&mut s)?;
                        }
                        next::<($p, $q), _>(&mut s)?;
                    } else {
                        next::<f32, _>(&mut s)?;
                    }
                });
            };
        }
        tier!(TierA, u8, f32);
        tier!(TierB, f32, u8);
        let (a, b) = (complete::<TierA>(), complete::<TierB>());
        assert!(a.contains("tuple2;u8;f32;") && b.contains("tuple2;f32;u8;"), "{a}\n{b}");
    }

    /// A tag variant the impl always refuses, after reading a second tree when the first is
    /// deep: the tree that closed after the site under its own trial there is not learned for
    /// good by that, so the type traces as one that never reads the second tree.
    #[test]
    fn a_list_on_trial_at_a_site_is_not_learned_for_good_by_its_own_trial() {
        #[derive(Deserialize, PartialEq)]
        #[allow(dead_code)]
        enum Kind {
            A,
            B,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Node {
            kids: Vec<Node>,
            next: Option<Box<Node>>,
        }
        fn deep(n: &Node) -> bool {
            n.kids.first().is_some_and(|k| k.next.as_ref().is_some_and(|n| !n.kids.is_empty()))
        }
        macro_rules! refused {
            ($t:ident, $deep:expr) => {
                struct $t;
                seq_impl!($t, deserialize_tuple(4), |s| {
                    let n = next::<Node, _>(&mut s)?;
                    if next::<Kind, _>(&mut s)? == Kind::B {
                        if $deep && deep(&n) {
                            next::<Node, _>(&mut s)?;
                        }
                        return Err(A::Error::custom("B is not supported"));
                    }
                    next::<f32, _>(&mut s)?;
                });
            };
        }
        refused!(Deep, true);
        refused!(Flat, false);
        assert_eq!(complete::<Deep>(), complete::<Flat>());
        assert_eq!(complete::<[Deep; 4]>(), complete::<[Flat; 4]>());
    }
}
