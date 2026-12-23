//! Shared helpers for the integration tests.
#![allow(dead_code)]

pub mod generic;
pub mod large;
pub mod matches;
pub mod programs;
pub mod skip;
pub mod typed;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A small deterministic random number generator (SplitMix64). The tests
/// need reproducible streams from a seed, not statistical quality.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A number in `0..n`. `n` must not be zero.
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    /// A number in `lo..=hi`.
    pub fn range(&mut self, lo: usize, hi: usize) -> usize {
        lo + self.below(hi - lo + 1)
    }

    /// True with probability `percent` in 100.
    pub fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

/// How many rounds a randomised test runs: `default`, scaled by the
/// `TARN_FUZZ` environment variable (a multiplier; `TARN_FUZZ=50` for a long
/// run).
pub fn rounds(default: u64) -> u64 {
    let scale = std::env::var("TARN_FUZZ")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(1);
    default * scale.max(1)
}

/// The first seed of a randomised test: 0, or `TARN_SEED` to replay a
/// failure.
pub fn first_seed() -> u64 {
    std::env::var("TARN_SEED")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0)
}

/// All `.tarn` files below `dir`, sorted.
pub fn tarn_files(dir: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
            .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
            .map(|e| e.expect("entry").path())
            .collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|e| e == "tarn") {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, &mut out);
    out
}

/// Runs `check` on the inputs `make` produces from consecutive seeds.
///
/// A panic in `check` fails the test with the seed and the input, so the
/// case can be replayed with `TARN_SEED`. An input that takes longer than
/// 20 seconds is reported the same way: the parser must terminate on
/// everything.
pub fn fuzz(
    name: &str,
    rounds: u64,
    make: impl Fn(u64) -> String + Sync,
    check: impl Fn(&str) + Sync,
) {
    let current = Arc::new(AtomicU64::new(u64::MAX));
    let input = Arc::new(Mutex::new(String::new()));
    let done = Arc::new(AtomicU64::new(0));

    // The watchdog aborts the whole test binary if one input hangs.
    {
        let (current, input, done) = (current.clone(), input.clone(), done.clone());
        let name = name.to_string();
        std::thread::spawn(move || {
            let mut last = u64::MAX;
            let mut stuck = 0;
            loop {
                std::thread::sleep(Duration::from_millis(500));
                if done.load(Ordering::Relaxed) == 1 {
                    return;
                }
                let now = current.load(Ordering::Relaxed);
                stuck = if now == last && now != u64::MAX {
                    stuck + 1
                } else {
                    0
                };
                last = now;
                if stuck >= 40 {
                    let text = input.lock().map(|s| s.clone()).unwrap_or_default();
                    // Written straight to the terminal: the test harness
                    // would swallow `eprintln!` when the process aborts.
                    let report = format!(
                        "{name}: seed {now} did not finish in 20 seconds\n--- input ---\n{text}\n---\n"
                    );
                    let _ = std::io::Write::write_all(&mut std::io::stderr(), report.as_bytes());
                    std::process::abort();
                }
            }
        });
    }

    let start = first_seed();
    let failure = tarn::stack::with_deep_stack(|| {
        for seed in start..start + rounds {
            let text = make(seed);
            if let Ok(mut slot) = input.lock() {
                slot.clone_from(&text);
            }
            current.store(seed, Ordering::Relaxed);
            if let Some(message) = failure_of(&check, &text) {
                // Keep the watchdog quiet while the input is being shrunk.
                current.store(u64::MAX, Ordering::Relaxed);
                let small = shrink(&text, &message, &check);
                let small_message = failure_of(&check, &small).unwrap_or_else(|| message.clone());
                return Some((seed, small, small_message));
            }
        }
        None
    });
    done.store(1, Ordering::Relaxed);
    if let Some((seed, text, message)) = failure {
        panic!(
            "{name}: seed {seed} failed (replay with TARN_SEED={seed})\n{message}\n--- input, shrunk ---\n{text}\n---"
        );
    }
}

/// Runs `check` and returns the panic message if it fails.
fn failure_of(check: &impl Fn(&str), text: &str) -> Option<String> {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| check(text)));
    result.err().map(|panic| {
        panic
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_else(|| "panic".to_string())
    })
}

/// Makes a failing input smaller by deleting pieces of it for as long as it
/// still fails in the same way (the same first line of the message).
fn shrink(text: &str, message: &str, check: &impl Fn(&str)) -> String {
    // Two lines: an assertion's own text, then (for a rejected program) the
    // headline of the syntax error.
    let kind = |m: &str| m.lines().take(2).collect::<Vec<_>>().join("\n");
    let wanted = kind(message);
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let started = std::time::Instant::now();

    let budget = Duration::from_secs(20);
    let still_fails =
        |candidate: &str| failure_of(check, candidate).is_some_and(|m| kind(&m) == wanted);

    // Whole lines first, which is quick, then single characters.
    let mut best = text.to_string();
    for by_lines in [true, false] {
        let mut pieces: Vec<String> = if by_lines {
            best.split_inclusive('\n').map(str::to_string).collect()
        } else {
            best.chars().map(String::from).collect()
        };
        let mut size = (pieces.len() / 2).max(1);
        while started.elapsed() < budget {
            let mut at = 0;
            let mut removed_any = false;
            while at < pieces.len() && started.elapsed() < budget {
                let end = (at + size).min(pieces.len());
                let candidate: String = pieces[..at]
                    .iter()
                    .chain(&pieces[end..])
                    .map(String::as_str)
                    .collect();
                if still_fails(&candidate) {
                    pieces.drain(at..end);
                    removed_any = true;
                } else {
                    at = end;
                }
            }
            if size == 1 && !removed_any {
                break;
            }
            if !removed_any || size > 1 {
                size = (size / 2).max(1);
            }
        }
        best = pieces.concat();
    }
    std::panic::set_hook(previous_hook);
    best
}

/// What the backends rely on in a program that was checked without errors:
/// every type is known, and every reference points at something.
pub fn verify(program: &mut tarn::hir::Program) -> Result<(), String> {
    use tarn::hir::{ExprKind, Stmt};
    use tarn::types::Ty;

    fn known(t: &Ty) -> bool {
        match t {
            Ty::Var(_) | Ty::Error => false,
            Ty::List(t) => known(t),
            Ty::Tuple(ts) => ts.iter().all(known),
            Ty::Fn(ps, r) => ps.iter().all(known) && known(r),
            Ty::Adt(_, _, ts) => ts.iter().all(known),
            _ => true,
        }
    }

    // No type has more parts than a type may have (SPEC 16), also where
    // nothing in the source has that type.
    fn parts(t: &Ty) -> usize {
        1 + match t {
            Ty::List(t) => parts(t),
            Ty::Tuple(ts) | Ty::Adt(_, _, ts) => ts.iter().map(parts).sum(),
            Ty::Fn(ps, r) => ps.iter().map(parts).sum::<usize>() + parts(r),
            _ => 0,
        }
    }
    let fits = |t: &Ty| parts(t) <= large::MAX_PARTS;

    let shapes: Vec<(usize, usize, bool)> = program
        .fns
        .iter()
        .map(|f| {
            (
                f.type_params.len(),
                f.param_types.len(),
                f.body.is_some() || f.intrinsic.is_some(),
            )
        })
        .collect();
    let adts = program.adts.len();
    let mut problems: Vec<String> = Vec::new();
    for f in &mut program.fns {
        let name = f.name.clone();
        let mut bad = |what: String| problems.push(format!("{name}: {what}"));
        if !f.param_types.iter().all(known) || !known(&f.ret) {
            bad("unknown type in the signature".to_string());
        }
        if !f.param_types.iter().all(fits) || !fits(&f.ret) {
            bad("a type in the signature is too large".to_string());
        }
        // A function without a body is built into the backends and has no
        // locals at all.
        if f.body.is_some()
            && (f.params as usize != f.param_types.len() || f.params as usize > f.locals.len())
        {
            bad("parameter count and locals disagree".to_string());
        }
        for l in &f.locals {
            if !known(&l.ty) {
                bad(format!("local `{}` has the type `{}`", l.name, l.ty));
            }
            if !fits(&l.ty) {
                bad(format!(
                    "local `{}` has a type of {} parts",
                    l.name,
                    parts(&l.ty)
                ));
            }
        }
        let locals = f.locals.len() as u32;
        if let Some(body) = &mut f.body {
            body.walk_mut(&mut |e| {
                if !known(&e.ty) {
                    bad(format!("an expression has the type `{}`", e.ty));
                }
                if !fits(&e.ty) {
                    bad(format!(
                        "an expression has a type of {} parts",
                        parts(&e.ty)
                    ));
                }
                let mut local = |id: tarn::hir::LocalId| {
                    if id.0 >= locals {
                        bad(format!("local {} does not exist", id.0));
                    }
                };
                match &e.kind {
                    ExprKind::Local(id) => local(*id),
                    ExprKind::ForRange { local: id, .. } => local(*id),
                    ExprKind::Lambda { captures, .. } => captures.iter().for_each(|c| local(*c)),
                    ExprKind::Block(stmts, _) => {
                        for s in stmts {
                            if let Stmt::Assign {
                                place: tarn::hir::Place::Local(id),
                                ..
                            } = s
                            {
                                local(*id);
                            }
                        }
                    }
                    _ => {}
                }
                match &e.kind {
                    ExprKind::Call { func, targs, args } => match shapes.get(func.0 as usize) {
                        None => bad(format!("function {} does not exist", func.0)),
                        Some((tparams, params, has_code)) => {
                            if *tparams != targs.len() || !targs.iter().all(known) {
                                bad(format!(
                                    "call of function {} with wrong type arguments",
                                    func.0
                                ));
                            }
                            if *params != args.len() {
                                bad(format!(
                                    "call of function {} with {} arguments",
                                    func.0,
                                    args.len()
                                ));
                            }
                            if !has_code {
                                bad(format!("call of function {}, which has no code", func.0));
                            }
                        }
                    },
                    ExprKind::FnRef { func, targs } => match shapes.get(func.0 as usize) {
                        None => bad(format!("function {} does not exist", func.0)),
                        Some((tparams, _, _)) => {
                            if *tparams != targs.len() || !targs.iter().all(known) {
                                bad(format!(
                                    "reference to function {} with wrong type arguments",
                                    func.0
                                ));
                            }
                        }
                    },
                    ExprKind::Struct { adt, .. } | ExprKind::Variant { adt, .. }
                        if adt.0 as usize >= adts =>
                    {
                        bad(format!("type {} does not exist", adt.0));
                    }
                    _ => {}
                }
            });
        }
    }
    if let Some(entry) = program.entry
        && entry.0 as usize >= shapes.len()
    {
        problems.push("the entry function does not exist".to_string());
    }
    if problems.is_empty() {
        Ok(())
    } else {
        problems.truncate(10);
        Err(problems.join("\n"))
    }
}
