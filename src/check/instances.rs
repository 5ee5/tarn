//! Generic recursion that would never stop making instances (SPEC 5.7), and
//! programs that need more instances than can be made (SPEC 16).
//!
//! Machine code has one version of a generic function, and one description
//! of a generic type, per list of type arguments (an *instance*). A function
//! that calls itself with a larger type each time, or a type that contains
//! itself with a larger argument, would need endlessly many. The interpreter
//! could run such a program; the native backend could never finish compiling
//! it. So it is an error here, for every backend alike.
//!
//! The rule is the one of ECMA-335 (II.9.2) for generic types. Every type
//! parameter is a point. Where `f` uses `g` with a type argument for `Q`
//! that mentions `f`'s parameter `P`, there is an arrow from `P` to `Q`; the
//! arrow *grows* if the argument is more than `P` itself. The instances are
//! finite exactly when no growing arrow lies on a cycle.
//!
//! Finite is not few. What the declarations without type parameters need,
//! and what that needs in turn, is counted here, and a program with too
//! many instances, too large a one or too much in all of them together is
//! refused as well. Too large is also an instance in which a type has more
//! parts than a type may have: the body of `fn f[T](x: T)` was checked with
//! `T` as one part, and a tuple of a thousand `x` in it is a thousand times
//! the size of what `T` is.
//!
//! The counting itself must not be what a program is too much for. The
//! type arguments of the instances are not written out for it: a type that
//! stands for a type parameter is held once however many instances have it
//! (`Types`), and an instance is a list of numbers.

use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use super::Checker;
use super::infer::parts_with;
use super::large::brief;
use crate::diag::Diagnostic;
use crate::hir::{Adt, AdtKind, ExprKind, FnId, Program};
use crate::source::Span;
use crate::types::{AdtId, Ty};

/// The most instances of generic functions and types a program may need.
pub const MAX_INSTANCES: usize = 100_000;
/// The most parts the type arguments of one instance may have together.
/// `(Int, List[Str])` has four: the tuple, `Int`, the list and `Str`.
pub const MAX_PARTS: usize = 10_000;
/// The most parts the type arguments of all instances of a program may
/// have together. The two limits above allow a thousand times as many,
/// which no compiler holds: seven type parameters that are passed on in
/// every order, with seven types of a thousand parts, are 5,040 instances
/// and 36 million parts from twenty lines.
pub const MAX_TOTAL_PARTS: usize = 2_000_000;

/// The types that stand for type parameters in the instances of a program,
/// each of them held once and known by its number: `(Int, Int)` is one
/// type however many instances have it, and inside however many types. So
/// what the instances of a program take here is what they have that is
/// different, not the sum of what they are written as.
#[derive(Default)]
struct Types {
    shapes: Vec<Shape>,
    /// The number of parts of each.
    parts: Vec<usize>,
    numbers: HashMap<Shape, u32>,
}

/// A type, with numbers for the types inside it.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Shape {
    /// A type that has no types inside it.
    Plain(Ty),
    List(u32),
    Tuple(Vec<u32>),
    Fn(Vec<u32>, u32),
    Adt(AdtId, Rc<str>, Vec<u32>),
}

impl Types {
    /// The number of `ty` with the types `args` in place of its type
    /// parameters: what `Ty::subst` makes, without making it.
    fn with(&mut self, ty: &Ty, args: &[u32]) -> u32 {
        let mut parts = 1;
        let mut inner = |types: &mut Types, t: &Ty| {
            let number = types.with(t, args);
            parts += types.parts[number as usize];
            number
        };
        let shape = match ty {
            Ty::Param(i, _) => match args.get(*i as usize) {
                Some(number) => return *number,
                None => Shape::Plain(ty.clone()),
            },
            Ty::List(t) => Shape::List(inner(self, t)),
            Ty::Tuple(ts) => Shape::Tuple(ts.iter().map(|t| inner(self, t)).collect()),
            Ty::Fn(ps, r) => {
                let ps = ps.iter().map(|t| inner(self, t)).collect();
                Shape::Fn(ps, inner(self, r))
            }
            Ty::Adt(id, name, ts) => {
                let ts = ts.iter().map(|t| inner(self, t)).collect();
                Shape::Adt(*id, name.clone(), ts)
            }
            _ => Shape::Plain(ty.clone()),
        };
        if let Some(number) = self.numbers.get(&shape) {
            return *number;
        }
        let number = self.shapes.len() as u32;
        self.shapes.push(shape.clone());
        self.parts.push(parts);
        self.numbers.insert(shape, number);
        number
    }

    /// The type with a number, written out.
    fn ty(&self, number: u32) -> Ty {
        let all = |numbers: &[u32]| numbers.iter().map(|n| self.ty(*n)).collect();
        match &self.shapes[number as usize] {
            Shape::Plain(ty) => ty.clone(),
            Shape::List(t) => Ty::List(Box::new(self.ty(*t))),
            Shape::Tuple(ts) => Ty::Tuple(all(ts)),
            Shape::Fn(ps, r) => Ty::Fn(all(ps), Box::new(self.ty(*r))),
            Shape::Adt(id, name, ts) => Ty::Adt(*id, name.clone(), all(ts)),
        }
    }
}

/// An instance on the way to a place that is reported: its type arguments
/// are written out where they are few enough to be shown.
type Step = (Owner, Option<Vec<Ty>>);

/// The most parts that the type arguments of an instance are shown with.
const SHOWN_PARTS: usize = 60;

/// What has type parameters: a function (a lambda has those of the function
/// it is written in) or a struct or enum.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Owner {
    Fn(FnId),
    Adt(AdtId),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum How {
    /// A call.
    Calls,
    /// A function used as a value.
    Names,
    /// A lambda expression: its code is an instance like any other, with
    /// the type arguments of the function around it.
    Lambda,
    /// A type that appears in a function, or in a field of a type.
    Holds,
}

/// A place where an instance of `user` needs an instance of `used`.
struct Site {
    user: Owner,
    used: Owner,
    /// The type arguments of `used`, in terms of the parameters of `user`.
    args: Vec<Ty>,
    span: Span,
    how: How,
}

/// A type with type parameters in it, in a function or of a field: in an
/// instance it has `fixed` parts and, for each parameter, those of the type
/// argument `times` over.
struct Grows {
    fixed: usize,
    times: Vec<usize>,
    span: Span,
    of: Of,
}

/// What a type that grows is the type of.
#[derive(Clone, Copy)]
enum Of {
    Expr,
    /// A local, a parameter or the result of the function at the span.
    Function,
    Field,
}

struct Arrow {
    from: usize,
    to: usize,
    grows: bool,
    site: usize,
}

struct Graph<'p> {
    program: &'p Program,
    /// The sites of one user lie together: see `fn_sites` and `adt_sites`.
    sites: Vec<Site>,
    arrows: Vec<Arrow>,
    /// The number of the first type parameter of each function and type.
    fn_base: Vec<usize>,
    adt_base: Vec<usize>,
    /// Where the sites of each function and type begin and end.
    fn_sites: Vec<(usize, usize)>,
    adt_sites: Vec<(usize, usize)>,
    /// The types of each function and type that are the largest for some
    /// type arguments: the others are smaller than one of these whatever
    /// the arguments.
    fn_types: Vec<Vec<Grows>>,
    adt_types: Vec<Vec<Grows>>,
    /// The arrows that leave each point.
    out: Vec<Vec<usize>>,
    /// For each type parameter of each struct and enum: whether a
    /// description of the type needs one of the argument. Where it does
    /// not, the types inside the argument are not needed for its sake;
    /// the argument still tells one instance of the type from another.
    described: Vec<Vec<bool>>,
}

/// Why an instance cannot be made (SPEC 16).
#[derive(Clone, Copy)]
enum Too {
    /// Its type arguments have too many parts.
    Large,
    /// It is one instance too many.
    Many,
    /// With it, the type arguments of all instances have too many parts:
    /// its own have this many.
    Much(usize),
}

/// One fault: a place where a type argument grows on the way round.
struct Cycle {
    /// The arrows of the way round in order, the first of them growing.
    arrows: Vec<usize>,
    /// Every growing arrow of the same place that lies on a cycle.
    growing: Vec<usize>,
}

impl<'a> Checker<'a> {
    /// Reports generic functions and types that would need endlessly many
    /// instances of themselves, and programs that need too many.
    pub(super) fn check_instances(&mut self) {
        let graph = Graph::new(&self.program);
        let mut diags: Vec<Diagnostic> = graph
            .endless()
            .iter()
            .map(|cycle| graph.report(self, cycle))
            .collect();
        // Counting ends only where the instances do, and it says nothing
        // true about a program that is wrong in another way.
        if diags.is_empty() && !self.diags.iter().any(|d| d.is_error()) {
            diags.extend(graph.too_much(self));
        }
        for d in diags {
            self.err(d);
        }
    }
}

fn fields(adt: &Adt) -> Vec<(&Ty, Span)> {
    match &adt.kind {
        AdtKind::Struct(fs) => fs.iter().map(|f| (&f.ty, f.span)).collect(),
        AdtKind::Enum(vs) => vs
            .iter()
            .flat_map(|v| v.fields.iter().map(|t| (t, v.span)))
            .collect(),
    }
}

/// Whether a description of `ty` needs one of what stands for the type
/// parameter `p`. The description of a function type needs nothing, and
/// the one of a struct or enum needs those of its fields: an argument
/// matters only where the fields have it.
fn shows(ty: &Ty, p: u32, described: &[Vec<bool>]) -> bool {
    match ty {
        Ty::Param(i, _) => *i == p,
        Ty::List(t) => shows(t, p, described),
        Ty::Tuple(ts) => ts.iter().any(|t| shows(t, p, described)),
        Ty::Adt(id, _, args) => args.iter().enumerate().any(|(j, t)| {
            described[id.0 as usize].get(j).copied().unwrap_or(false) && shows(t, p, described)
        }),
        _ => false,
    }
}

/// For each type parameter of each struct and enum, whether the fields
/// have it where a description reaches: not `T` in `struct Tag[T] { id:
/// Int }` or in `struct Thunk[T] { run: fn() -> T }`.
fn described(program: &Program) -> Vec<Vec<bool>> {
    let adts = &program.adts;
    let mut described: Vec<Vec<bool>> = adts
        .iter()
        .map(|a| vec![false; a.type_params.len()])
        .collect();
    // The types that mention each type in their fields: what to look at
    // again when something about it is found.
    let mut mentioned_by: Vec<Vec<usize>> = vec![Vec::new(); adts.len()];
    for (i, adt) in adts.iter().enumerate() {
        let mut inside = Vec::new();
        for (ty, _) in fields(adt) {
            adts_in(ty, &mut inside);
        }
        for id in inside {
            mentioned_by[id.0 as usize].push(i);
        }
    }
    let mut waiting: VecDeque<usize> = (0..adts.len()).collect();
    let mut queued = vec![true; adts.len()];
    while let Some(i) = waiting.pop_front() {
        queued[i] = false;
        let own = fields(&adts[i]);
        let mut found = false;
        for p in 0..adts[i].type_params.len() {
            if !described[i][p] && own.iter().any(|(t, _)| shows(t, p as u32, &described)) {
                described[i][p] = true;
                found = true;
            }
        }
        if found {
            for &user in &mentioned_by[i] {
                if !queued[user] {
                    queued[user] = true;
                    waiting.push_back(user);
                }
            }
        }
    }
    described
}

/// Every struct and enum that occurs in `ty`, anywhere, once.
fn adts_in(ty: &Ty, out: &mut Vec<AdtId>) {
    match ty {
        Ty::List(t) => adts_in(t, out),
        Ty::Tuple(ts) => ts.iter().for_each(|t| adts_in(t, out)),
        Ty::Fn(ps, r) => {
            ps.iter().for_each(|t| adts_in(t, out));
            adts_in(r, out);
        }
        Ty::Adt(id, _, args) => {
            if !out.contains(id) {
                out.push(*id);
            }
            args.iter().for_each(|t| adts_in(t, out));
        }
        _ => {}
    }
}

/// Calls `f` with every struct or enum type that a description of `ty`
/// needs one of, and its arguments: what the native backend's `desc` goes
/// through. `seen` holds the types this was done for before, so that a type
/// nested a thousand deep is not walked a thousand times. It holds them
/// where they are in the program: a copy of each, at every level of a
/// type that is nested ten thousand deep, is fifty million parts.
fn each_described<'p>(
    ty: &'p Ty,
    described: &[Vec<bool>],
    seen: &mut HashSet<&'p Ty>,
    f: &mut dyn FnMut(AdtId, &[Ty]),
) {
    if !matches!(ty, Ty::List(_) | Ty::Tuple(_) | Ty::Adt(..)) || !seen.insert(ty) {
        return;
    }
    match ty {
        Ty::List(t) => each_described(t, described, seen, f),
        Ty::Tuple(ts) => {
            for t in ts {
                each_described(t, described, seen, f);
            }
        }
        Ty::Adt(id, _, args) => {
            f(*id, args);
            for (j, t) in args.iter().enumerate() {
                if described[id.0 as usize].get(j).copied().unwrap_or(false) {
                    each_described(t, described, seen, f);
                }
            }
        }
        _ => {}
    }
}

/// The type parameters that occur in `ty`.
fn params_in(ty: &Ty, out: &mut Vec<u32>) {
    match ty {
        Ty::Param(i, _) if !out.contains(i) => out.push(*i),
        Ty::List(t) => params_in(t, out),
        Ty::Tuple(ts) | Ty::Adt(_, _, ts) => ts.iter().for_each(|t| params_in(t, out)),
        Ty::Fn(ps, r) => {
            ps.iter().for_each(|t| params_in(t, out));
            params_in(r, out);
        }
        _ => {}
    }
}

/// Adds the number of parts of a type to `n`, counting no further once
/// `n` is above `most`.
fn count_parts(ty: &Ty, most: usize, n: &mut usize) {
    *n += 1;
    if *n > most {
        return;
    }
    match ty {
        Ty::List(t) => count_parts(t, most, n),
        Ty::Tuple(ts) | Ty::Adt(_, _, ts) => {
            for t in ts {
                count_parts(t, most, n);
            }
        }
        Ty::Fn(ps, r) => {
            for t in ps {
                count_parts(t, most, n);
            }
            count_parts(r, most, n);
        }
        _ => {}
    }
}

/// Notes a type of a function or a type declaration with `params` type
/// parameters, if its size depends on what stands for them and none of
/// `largest` is at least as large for all arguments.
fn note_type(
    largest: &mut Vec<Grows>,
    times: &mut Vec<usize>,
    params: usize,
    ty: &Ty,
    span: Span,
    of: Of,
) {
    fn count(ty: &Ty, fixed: &mut usize, times: &mut [usize]) {
        match ty {
            Ty::Param(p, _) => match times.get_mut(*p as usize) {
                Some(n) => *n += 1,
                None => *fixed += 1,
            },
            Ty::List(t) => {
                *fixed += 1;
                count(t, fixed, times);
            }
            Ty::Tuple(ts) | Ty::Adt(_, _, ts) => {
                *fixed += 1;
                ts.iter().for_each(|t| count(t, fixed, times));
            }
            Ty::Fn(ps, r) => {
                *fixed += 1;
                ps.iter().for_each(|t| count(t, fixed, times));
                count(r, fixed, times);
            }
            _ => *fixed += 1,
        }
    }
    // A parameter by itself is as large as its argument, which is counted
    // with the arguments.
    if !matches!(ty, Ty::List(_) | Ty::Tuple(_) | Ty::Fn(..) | Ty::Adt(..)) {
        return;
    }
    // `times` is only room to count in, kept from one type to the next.
    let mut fixed = 0;
    times.clear();
    times.resize(params, 0);
    count(ty, &mut fixed, times);
    if times.iter().all(|n| *n == 0) {
        return;
    }
    let covers = |a: (usize, &[usize]), b: (usize, &[usize])| {
        a.0 >= b.0 && a.1.iter().zip(b.1).all(|(x, y)| x >= y)
    };
    if largest
        .iter()
        .any(|g| covers((g.fixed, &g.times), (fixed, times)))
    {
        return;
    }
    largest.retain(|g| !covers((fixed, times), (g.fixed, &g.times)));
    largest.push(Grows {
        fixed,
        times: times.clone(),
        span,
        of,
    });
}

/// Whether the types have more than `most` parts together.
fn larger_than(args: &[Ty], most: usize) -> bool {
    let mut n = 0;
    for t in args {
        count_parts(t, most, &mut n);
    }
    n > most
}

impl<'p> Graph<'p> {
    fn new(program: &'p Program) -> Graph<'p> {
        let mut points = 0;
        let mut fn_base = Vec::with_capacity(program.fns.len());
        for f in &program.fns {
            fn_base.push(points);
            points += f.type_params.len();
        }
        let mut adt_base = Vec::with_capacity(program.adts.len());
        for adt in &program.adts {
            adt_base.push(points);
            points += adt.type_params.len();
        }
        let mut g = Graph {
            program,
            sites: Vec::new(),
            arrows: Vec::new(),
            fn_base,
            adt_base,
            fn_sites: Vec::with_capacity(program.fns.len()),
            adt_sites: Vec::with_capacity(program.adts.len()),
            fn_types: Vec::with_capacity(program.fns.len()),
            adt_types: Vec::with_capacity(program.adts.len()),
            out: vec![Vec::new(); points],
            described: described(program),
        };
        g.collect();
        for (i, site) in g.sites.iter().enumerate() {
            let (user, used) = (g.params(site.user), g.params(site.used));
            if user.is_empty() {
                continue;
            }
            for (j, arg) in site.args.iter().enumerate().take(used.len()) {
                let mut inside = Vec::new();
                params_in(arg, &mut inside);
                for p in inside {
                    if (p as usize) < user.len() {
                        g.arrows.push(Arrow {
                            from: g.point(site.user, p as usize),
                            to: g.point(site.used, j),
                            grows: !matches!(arg, Ty::Param(..)),
                            site: i,
                        });
                    }
                }
            }
        }
        for (i, a) in g.arrows.iter().enumerate() {
            g.out[a.from].push(i);
        }
        g
    }

    fn params(&self, owner: Owner) -> &'p [std::rc::Rc<str>] {
        match owner {
            Owner::Fn(f) => &self.program.fns[f.0 as usize].type_params,
            Owner::Adt(a) => &self.program.adts[a.0 as usize].type_params,
        }
    }

    fn point(&self, owner: Owner, param: usize) -> usize {
        match owner {
            Owner::Fn(f) => self.fn_base[f.0 as usize] + param,
            Owner::Adt(a) => self.adt_base[a.0 as usize] + param,
        }
    }

    /// The sites at which `owner` uses something.
    fn sites_of(&self, owner: Owner) -> std::ops::Range<usize> {
        let (lo, hi) = match owner {
            Owner::Fn(f) => self.fn_sites[f.0 as usize],
            Owner::Adt(a) => self.adt_sites[a.0 as usize],
        };
        lo..hi
    }

    /// The parameters of `owner` as types: the arguments of the instance
    /// that stands for all of them.
    fn own_args(&self, owner: Owner) -> Vec<Ty> {
        self.params(owner)
            .iter()
            .enumerate()
            .map(|(i, name)| Ty::Param(i as u32, name.clone()))
            .collect()
    }

    /// Everything an instance of a function or type makes the native
    /// backend produce: the instances it calls or names, the code of its
    /// lambdas, and the descriptions of the types it mentions. Declarations
    /// without type parameters are gone through as well: the count of the
    /// instances starts from them.
    fn collect(&mut self) {
        let program = self.program;
        let described = std::mem::take(&mut self.described);
        for (index, f) in program.fns.iter().enumerate() {
            let first = self.sites.len();
            let user = Owner::Fn(FnId(index as u32));
            let mut seen: HashSet<&'p Ty> = HashSet::new();
            let mut sites = Vec::new();
            let params = f.type_params.len();
            let (mut largest, mut room) = (Vec::new(), Vec::new());
            let mut hold = |ty: &'p Ty, span: Span, sites: &mut Vec<Site>| {
                each_described(ty, &described, &mut seen, &mut |id, args| {
                    if !args.is_empty() {
                        sites.push(Site {
                            user,
                            used: Owner::Adt(id),
                            args: args.to_vec(),
                            span,
                            how: How::Holds,
                        });
                    }
                });
            };
            if let Some(body) = &f.body {
                body.walk(&mut |e| {
                    match &e.kind {
                        ExprKind::Call { func, targs, .. } | ExprKind::FnRef { func, targs }
                            if !targs.is_empty() =>
                        {
                            sites.push(Site {
                                user,
                                used: Owner::Fn(*func),
                                args: targs.clone(),
                                span: e.span,
                                how: match e.kind {
                                    ExprKind::Call { .. } => How::Calls,
                                    _ => How::Names,
                                },
                            });
                            for t in targs {
                                hold(t, e.span, &mut sites);
                            }
                        }
                        // The lambda of a function without type parameters
                        // has none either, and is counted from by itself.
                        ExprKind::Lambda { func, .. } if !f.type_params.is_empty() => {
                            sites.push(Site {
                                user,
                                used: Owner::Fn(*func),
                                args: self.own_args(user),
                                span: e.span,
                                how: How::Lambda,
                            })
                        }
                        _ => {}
                    }
                    hold(&e.ty, e.span, &mut sites);
                    if params > 0 {
                        note_type(&mut largest, &mut room, params, &e.ty, e.span, Of::Expr);
                    }
                });
            }
            for ty in f
                .locals
                .iter()
                .map(|l| &l.ty)
                .chain(&f.param_types)
                .chain([&f.ret])
            {
                hold(ty, f.span, &mut sites);
                if params > 0 {
                    note_type(&mut largest, &mut room, params, ty, f.span, Of::Function);
                }
            }
            self.sites.append(&mut sites);
            self.fn_sites.push((first, self.sites.len()));
            self.fn_types.push(largest);
        }
        for (index, adt) in program.adts.iter().enumerate() {
            let first = self.sites.len();
            let id = AdtId(index as u32);
            let user = Owner::Adt(id);
            let mut seen: HashSet<&'p Ty> = HashSet::new();
            let (mut largest, mut room) = (Vec::new(), Vec::new());
            for (ty, span) in fields(adt) {
                let params = adt.type_params.len();
                note_type(&mut largest, &mut room, params, ty, span, Of::Field);
                each_described(ty, &described, &mut seen, &mut |used, args| {
                    if !args.is_empty() {
                        self.sites.push(Site {
                            user,
                            used: Owner::Adt(used),
                            args: args.to_vec(),
                            span,
                            how: How::Holds,
                        });
                    }
                });
            }
            // The description of a map names the three functions of the
            // library that compare, print and hash it.
            let lang = &program.lang;
            if lang.map == Some(id) {
                for hook in [lang.map_eq, lang.map_text, lang.map_hash]
                    .into_iter()
                    .flatten()
                {
                    self.sites.push(Site {
                        user,
                        used: Owner::Fn(hook),
                        args: self.own_args(user),
                        span: adt.span,
                        how: How::Names,
                    });
                }
            }
            self.adt_sites.push((first, self.sites.len()));
            self.adt_types.push(largest);
        }
        self.described = described;
    }

    /// For each point the number of its group: two points are in one group
    /// when each can be reached from the other (Tarjan's algorithm, without
    /// recursion).
    fn groups(&self) -> Vec<usize> {
        const NONE: usize = usize::MAX;
        let n = self.out.len();
        let mut index = vec![NONE; n];
        let mut low = vec![0; n];
        let mut group = vec![NONE; n];
        let mut open: Vec<usize> = Vec::new();
        let mut is_open = vec![false; n];
        let (mut next, mut groups) = (0, 0);
        for root in 0..n {
            if index[root] != NONE {
                continue;
            }
            // Each point on the way, and how many of its arrows are done.
            let mut way: Vec<(usize, usize)> = vec![(root, 0)];
            index[root] = next;
            low[root] = next;
            next += 1;
            open.push(root);
            is_open[root] = true;
            while let Some(&(at, done)) = way.last() {
                if let Some(&a) = self.out[at].get(done) {
                    way.last_mut().expect("just seen").1 += 1;
                    let to = self.arrows[a].to;
                    if index[to] == NONE {
                        index[to] = next;
                        low[to] = next;
                        next += 1;
                        open.push(to);
                        is_open[to] = true;
                        way.push((to, 0));
                    } else if is_open[to] {
                        low[at] = low[at].min(index[to]);
                    }
                    continue;
                }
                way.pop();
                if let Some(&(before, _)) = way.last() {
                    low[before] = low[before].min(low[at]);
                }
                if low[at] == index[at] {
                    while let Some(p) = open.pop() {
                        is_open[p] = false;
                        group[p] = groups;
                        if p == at {
                            break;
                        }
                    }
                    groups += 1;
                }
            }
        }
        group
    }

    /// The shortest way from `start` to `end` that stays in their group,
    /// as arrows, read from its end. Empty if they are the same point.
    fn way_back(&self, start: usize, end: usize, group: &[usize]) -> Vec<usize> {
        let mut by: HashMap<usize, Option<usize>> = HashMap::new();
        by.insert(start, None);
        let mut queue = VecDeque::from([start]);
        while let Some(at) = queue.pop_front() {
            if at == end {
                break;
            }
            for &a in &self.out[at] {
                let to = self.arrows[a].to;
                if group[to] == group[start] && !by.contains_key(&to) {
                    by.insert(to, Some(a));
                    queue.push_back(to);
                }
            }
        }
        let mut back = Vec::new();
        let mut at = end;
        while let Some(Some(a)) = by.get(&at) {
            back.push(*a);
            at = self.arrows[*a].from;
        }
        back
    }

    /// The faults to report, in the order of the source: one for each place
    /// at which a type argument grows on a way that leads round.
    fn endless(&self) -> Vec<Cycle> {
        let group = self.groups();
        // An arrow lies on a cycle exactly when it stays in its group.
        let mut places: Vec<(usize, Vec<usize>)> = Vec::new();
        let mut place_of: HashMap<usize, usize> = HashMap::new();
        for (i, a) in self.arrows.iter().enumerate() {
            if a.grows && group[a.from] == group[a.to] {
                let at = *place_of.entry(a.site).or_insert_with(|| {
                    places.push((a.site, Vec::new()));
                    places.len() - 1
                });
                places[at].1.push(i);
            }
        }
        places.sort_by_key(|(site, _)| {
            let span = self.sites[*site].span;
            (span.file.0, span.lo, *site)
        });
        places
            .into_iter()
            .map(|(_, growing)| {
                let first = &self.arrows[growing[0]];
                let mut arrows = self.way_back(first.to, first.from, &group);
                arrows.push(growing[0]);
                arrows.reverse();
                Cycle { arrows, growing }
            })
            .collect()
    }

    /// Whether a function or type is declared in the standard library.
    fn is_std(&self, cx: &Checker, owner: Owner) -> bool {
        match owner {
            Owner::Fn(f) => self.program.fns[f.0 as usize].is_std,
            Owner::Adt(a) => cx.modules[self.program.adts[a.0 as usize].module as usize].is_std,
        }
    }

    fn is_lambda(&self, owner: Owner) -> bool {
        matches!(owner, Owner::Fn(f) if self.program.fns[f.0 as usize].name == "<lambda>")
    }

    fn name(&self, owner: Owner) -> &'p str {
        match owner {
            Owner::Fn(f) => &self.program.fns[f.0 as usize].name,
            Owner::Adt(a) => &self.program.adts[a.0 as usize].name,
        }
    }

    /// The name for a message. Two declarations of one name in two modules
    /// (`twice`) are told apart by their modules.
    fn title(&self, cx: &Checker, owner: Owner, twice: &[&str]) -> String {
        let name = self.name(owner);
        if !twice.contains(&name) {
            return name.to_string();
        }
        let module = match owner {
            Owner::Fn(f) => self.program.fns[f.0 as usize].module,
            Owner::Adt(a) => self.program.adts[a.0 as usize].module,
        };
        match cx.modules.get(module as usize) {
            Some(m) => format!("{}.{name}", m.name),
            None => name.to_string(),
        }
    }

    /// An instance as it is shown: `grow[(T, T)]`, `Stack[T].push[U]`.
    fn show(&self, cx: &Checker, owner: Owner, args: &[Ty], twice: &[&str]) -> String {
        let list = |args: &[Ty]| {
            if args.is_empty() {
                String::new()
            } else {
                let shown: Vec<String> = args.iter().map(|t| t.to_string()).collect();
                format!("[{}]", shown.join(", "))
            }
        };
        let title = self.title(cx, owner, twice);
        match owner {
            Owner::Adt(id) => {
                let name = self.program.adts[id.0 as usize].name.as_str();
                let shown = Ty::Adt(id, name.into(), args.to_vec()).to_string();
                // `T?` has no name to put a module before.
                match shown.strip_prefix(name) {
                    Some(rest) if title != name => format!("{title}{rest}"),
                    _ => shown,
                }
            }
            Owner::Fn(f) => {
                let of_owner = cx
                    .sigs
                    .get(f.0 as usize)
                    .map_or(0, |s| s.owner_params)
                    .min(args.len());
                match title.rsplit_once('.') {
                    Some((owner, method)) if of_owner > 0 => format!(
                        "{owner}{}.{method}{}",
                        list(&args[..of_owner]),
                        list(&args[of_owner..])
                    ),
                    _ => format!("{title}{}", list(args)),
                }
            }
        }
    }

    fn report(&self, cx: &Checker, cycle: &Cycle) -> Diagnostic {
        let sites: Vec<&Site> = cycle
            .arrows
            .iter()
            .map(|a| &self.sites[self.arrows[*a].site])
            .collect();

        // Who takes part, without the lambdas: they belong to the function
        // they are written in, which is on the cycle too.
        let mut owners: Vec<Owner> = Vec::new();
        for site in &sites {
            if !self.is_lambda(site.user) && !owners.contains(&site.user) {
                owners.push(site.user);
            }
        }
        let twice: Vec<&str> = owners
            .iter()
            .map(|o| self.name(*o))
            .filter(|n| owners.iter().filter(|o| self.name(**o) == *n).count() > 1)
            .collect();
        let types_only = sites.iter().all(|s| matches!(s.user, Owner::Adt(_)));
        let calls_only = sites
            .iter()
            .all(|s| matches!(s.how, How::Calls | How::Lambda));
        let (verb, verbs) = match (types_only, calls_only) {
            (true, _) => ("contain", "contains"),
            (false, true) => ("call", "calls"),
            (false, false) => ("use", "uses"),
        };
        let quoted: Vec<String> = owners
            .iter()
            .map(|o| format!("`{}`", self.title(cx, *o, &twice)))
            .collect();
        let message = match quoted.as_slice() {
            [one] => format!("{one} {verbs} itself with a type that grows every time"),
            [init @ .., last] if quoted.len() <= 4 => format!(
                "{} and {last} {verb} each other with a type that grows every time",
                init.join(", ")
            ),
            [a, b, c, rest @ ..] => format!(
                "{a}, {b}, {c} and {} others {verb} each other with a type that grows every time",
                rest.len()
            ),
            _ => "a type grows every time round this recursion".to_string(),
        };

        // What happens at the growing place: to each parameter that grows
        // there, once.
        let site = sites[0];
        let mut becomes: Vec<String> = Vec::new();
        let mut told: Vec<usize> = Vec::new();
        for a in cycle.growing.iter().map(|a| &self.arrows[*a]) {
            if told.contains(&a.from) {
                continue;
            }
            told.push(a.from);
            let from = &self.params(site.user)[a.from - self.point(site.user, 0)];
            let arg = &site.args[a.to - self.point(site.used, 0)];
            becomes.push(format!("`{from}` becomes `{arg}`"));
        }
        let label = match becomes.as_slice() {
            [one] => format!("{one} here"),
            [init @ .., last] if becomes.len() <= 3 => {
                format!("{} and {last} here", init.join(", "))
            }
            [a, b, rest @ ..] => format!("{a}, {b} and {} more grow here", rest.len()),
            [] => String::new(),
        };
        let mut d = Diagnostic::error(site.span, message).label(label);

        // The function or type that the growing place is in. A call in a
        // lambda belongs to the function around it, which is further back
        // on the way.
        let mut start = 0;
        for _ in 0..sites.len() {
            if !self.is_lambda(sites[start].user) {
                break;
            }
            start = (start + sites.len() - 1) % sites.len();
        }

        // The other places on the way round. One place can be on the way
        // twice, for two parameters.
        let mut shown = vec![site.span];
        let mut left_out = 0;
        for other in sites.iter().skip(1).filter(|s| s.how != How::Lambda) {
            if shown.contains(&other.span) {
                continue;
            }
            shown.push(other.span);
            if shown.len() > 4 {
                left_out += 1;
                continue;
            }
            let who = if self.is_lambda(other.user) {
                "a lambda".to_string()
            } else {
                format!("`{}`", self.title(cx, other.user, &twice))
            };
            let what = match other.how {
                How::Calls => "calls",
                How::Names | How::Lambda => "uses",
                How::Holds => "contains",
            };
            d = d.note_at(
                other.span,
                format!(
                    "and {who} {what} `{}` here",
                    self.title(cx, other.used, &twice)
                ),
            );
        }
        if left_out > 0 {
            let places = if left_out == 1 { "place" } else { "places" };
            d = d.note(format!(
                "and {left_out} more {places} on the way back to `{}`",
                self.title(cx, sites[start].user, &twice)
            ));
        }

        // The instances that follow from each other, while they can be
        // read: the growth shows at the first step.
        let mut args = self.own_args(sites[start].user);
        let mut chain = vec![self.show(cx, sites[start].user, &args, &twice)];
        'rounds: for round in 0..2 {
            for step in 0..sites.len() {
                let site = sites[(start + step) % sites.len()];
                // The next instance is at most this large times what is
                // written at the place, so nothing here grows out of hand.
                if larger_than(&args, 200) {
                    break 'rounds;
                }
                args = site.args.iter().map(|t| t.subst(&args)).collect();
                if self.is_lambda(site.used) {
                    continue;
                }
                let instance = self.show(cx, site.used, &args, &twice);
                let length: usize = chain.iter().map(String::len).sum();
                if chain.len() >= 2 && (instance.len() > 120 || length > 300 || chain.len() >= 8) {
                    break 'rounds;
                }
                chain.push(instance);
                let long = chain.len() >= 5 || chain.iter().map(String::len).sum::<usize>() > 90;
                if long && (round > 0 || step + 1 == sites.len()) {
                    break 'rounds;
                }
            }
        }
        let needs = if types_only { "contains" } else { "needs" };
        let mut story = format!("`{}`", chain[0]);
        for (i, instance) in chain.iter().enumerate().skip(1) {
            let which = if i == 1 { "" } else { ", which" };
            story.push_str(&format!("{which} {needs} `{instance}`"));
        }
        story.push_str(", and so on without end");
        d = d.note(story);

        d.help(if types_only {
            "every list of type arguments is a type of its own, so it must not grow from one level to the next; hold the values in a type that stays the same, such as a `List`"
        } else {
            "every list of type arguments is compiled as a function of its own, so it must not grow from one call to the next; pass a value whose type stays the same, such as a `List`"
        })
    }

    /// Counts the instances that the declarations without type parameters
    /// need, and reports the first that is one too many or too large, or
    /// with which they are too much together (SPEC 16). Called only when
    /// the instances are finitely many.
    fn too_much(&self, cx: &Checker) -> Option<Diagnostic> {
        struct Instance {
            owner: Owner,
            /// The numbers of the type arguments.
            args: Rc<[u32]>,
            /// The instance that needs this one, and the place where it
            /// does.
            from: Option<(usize, Span)>,
        }
        let program = self.program;
        let mut types = Types::default();
        let mut made: Vec<Instance> = Vec::new();
        let roots = (0..program.fns.len())
            .map(|i| Owner::Fn(FnId(i as u32)))
            .chain((0..program.adts.len()).map(|i| Owner::Adt(AdtId(i as u32))));
        // What the standard library needs for itself is counted first, to
        // the end, and the declarations of the program after that. The
        // library fits by itself, so the instance that is too much is one
        // that the program's own code needs, whatever the order of its
        // declarations: an error at a line of the library, on the way
        // from one part of it to another, would name nothing that the
        // reader has written.
        let mut own: Vec<Instance> = Vec::new();
        for owner in roots {
            if self.params(owner).is_empty() && !self.sites_of(owner).is_empty() {
                let root = Instance {
                    owner,
                    args: Rc::from([]),
                    from: None,
                };
                if self.is_std(cx, owner) {
                    made.push(root);
                } else {
                    own.push(root);
                }
            }
        }
        let mut seen: HashSet<(Owner, Rc<[u32]>)> = HashSet::new();
        let mut count = 0;
        // The parts of the type arguments of all instances so far.
        let mut total = 0;
        let mut at = 0;
        // The way to an instance, from a declaration without parameters.
        let way_to = |types: &Types, made: &[Instance], at: usize| {
            let mut way: Vec<Step> = Vec::new();
            let mut back = Some(at);
            while let Some(i) = back {
                let args = &made[i].args;
                let parts: usize = args.iter().map(|n| types.parts[*n as usize]).sum();
                let shown = parts <= SHOWN_PARTS;
                let args = shown.then(|| args.iter().map(|n| types.ty(*n)).collect());
                way.push((made[i].owner, args));
                back = made[i].from.map(|(i, _)| i);
            }
            way.reverse();
            way
        };
        // The place in the program where the standard library was entered
        // on the way to an instance, if the instance is one of the
        // library's. A type of the library is not for its user to change,
        // and a line of it is not where the program is too much: the
        // place is the one in the program that needs it, as for an error
        // when the program runs.
        let entered = |made: &[Instance], at: usize| {
            let mut inner = at;
            while self.is_std(cx, made[inner].owner) {
                let (outer, span) = made[inner].from?;
                if !self.is_std(cx, made[outer].owner) {
                    return Some(span);
                }
                inner = outer;
            }
            None
        };
        loop {
            if at == made.len() {
                if own.is_empty() {
                    break;
                }
                made.append(&mut own);
            }
            // The parts of each type argument: no more than `MAX_PARTS`
            // together, or the instance would not have been made.
            let sizes: Vec<usize> = (made[at].args.iter())
                .map(|n| types.parts[*n as usize])
                .collect();
            for s in self.sites_of(made[at].owner) {
                let site = &self.sites[s];
                // Counted before they are made: the arguments here can
                // have as many parts as those of this instance for each
                // part they are written with.
                let mut parts = 0;
                for t in &site.args {
                    parts_with(t, &sizes, MAX_PARTS, &mut parts);
                }
                let mut too = Too::Large;
                if parts <= MAX_PARTS {
                    let args: Rc<[u32]> = (site.args.iter())
                        .map(|t| types.with(t, &made[at].args))
                        .collect();
                    let key = (site.used, args);
                    if seen.contains(&key) {
                        continue;
                    }
                    count += 1;
                    total += parts;
                    too = if count > MAX_INSTANCES {
                        Too::Many
                    } else if total > MAX_TOTAL_PARTS {
                        Too::Much(parts)
                    } else {
                        made.push(Instance {
                            owner: key.0,
                            args: key.1.clone(),
                            from: Some((at, site.span)),
                        });
                        seen.insert(key);
                        continue;
                    };
                }
                let way = way_to(&types, &made, at);
                let entered = entered(&made, at);
                return Some(self.report_too_much(cx, site, &way, too, entered));
            }
            // What the instance uses is no larger than it may be. Its own
            // types are looked at after that, so that a type argument that
            // is too large is reported as that.
            let largest = match made[at].owner {
                Owner::Fn(f) => &self.fn_types[f.0 as usize],
                Owner::Adt(a) => &self.adt_types[a.0 as usize],
            };
            for grows in largest {
                let parts = grows.fixed
                    + (grows.times.iter().zip(&sizes))
                        .map(|(times, size)| times * size)
                        .sum::<usize>();
                if parts > MAX_PARTS {
                    let entered = entered(&made, at);
                    let way = way_to(&types, &made, at);
                    return Some(self.report_too_wide(cx, grows, parts, &sizes, &way, entered));
                }
            }
            at += 1;
        }
        None
    }

    /// The error for a type that has too many parts in an instance, the
    /// last of `way`.
    fn report_too_wide(
        &self,
        cx: &Checker,
        grows: &Grows,
        parts: usize,
        sizes: &[usize],
        way: &[Step],
        entered: Option<Span>,
    ) -> Diagnostic {
        let message = match (entered, grows.of) {
            (Some(_), _) => "a type gets too large in the standard library",
            (None, Of::Expr) => "the type of this expression gets too large",
            (None, Of::Function) => "a type of this function gets too large",
            (None, Of::Field) => "the type of a field gets too large here",
        };
        // `where `T` has 8191`, for the parameters the type has in it.
        let owner = way.last().map(|(owner, _)| *owner);
        let names = owner.map_or(&[][..], |owner| self.params(owner));
        let inside: Vec<String> = (names.iter().zip(sizes).zip(&grows.times))
            .filter(|(_, times)| **times > 0)
            .map(|((name, size), _)| format!("`{name}` has {size}"))
            .collect();
        let given = match inside.len() {
            0 => String::new(),
            1 => format!(" where {}", inside[0]),
            n if n <= 3 => format!(
                " where {} and {}",
                inside[..n - 1].join(", "),
                inside[n - 1]
            ),
            _ => String::new(),
        };
        let span = entered.unwrap_or(grows.span);
        let mut d = Diagnostic::error(span, message).label(format!(
            "{parts} parts{given}, and a type may have {MAX_PARTS}"
        ));
        let (mut story, more) = self.story(cx, way, 4);
        if !story.is_empty() {
            story.push_str(&match more {
                0 => ", in which the type is this large".to_string(),
                1 => ", and so on for 1 more step to the one in which the type is this large"
                    .to_string(),
                _ => format!(
                    ", and so on for {more} more steps to the one in which the type is this large"
                ),
            });
            d = d.note(story);
        }
        d.help("the code of a generic function and the fields of a generic type are checked once and used with every list of type arguments, each time with the arguments in place of the type parameters; use it with a smaller type, or hold the values in a type that does not grow, such as a `List`")
    }

    /// How it came to an instance: the first `most` steps of the way, while
    /// they can be read, and the number of steps that are left out.
    fn story(&self, cx: &Checker, way: &[Step], most: usize) -> (String, usize) {
        let named: Vec<String> = way
            .iter()
            .filter(|(owner, _)| !self.is_lambda(*owner))
            .map(|(owner, args)| match args {
                None => format!("{}[...]", self.name(*owner)),
                Some(args) => brief(self.show(cx, *owner, args, &[]), 60),
            })
            .collect();
        let told = named.len().min(most);
        let mut story = String::new();
        for (i, instance) in named.iter().take(told).enumerate() {
            story.push_str(match i {
                0 => "",
                1 => " needs ",
                _ => ", which needs ",
            });
            story.push_str(&format!("`{instance}`"));
        }
        (story, named.len() - told)
    }

    /// The error for an instance that cannot be made, which is needed at
    /// `site` by the last of `way`. `entered` is the place in the program
    /// that needs it, where `site` is in the standard library.
    fn report_too_much(
        &self,
        cx: &Checker,
        site: &Site,
        way: &[Step],
        too: Too,
        entered: Option<Span>,
    ) -> Diagnostic {
        let used = if self.is_lambda(site.used) {
            "a lambda".to_string()
        } else {
            format!("`{}`", self.name(site.used))
        };
        let too_large = matches!(too, Too::Large);
        let span = entered.unwrap_or(site.span);
        let needed = match entered {
            Some(_) => "is needed by the standard library for this",
            None => "is needed here",
        };
        let mut d = match too {
            Too::Large => Diagnostic::error(
                span,
                match entered {
                    Some(_) => {
                        format!("the type arguments of {used} get too large in the standard library")
                    }
                    None => format!("the type arguments of {used} get too large here"),
                },
            )
            .label(format!("more than {MAX_PARTS} parts")),
            Too::Many => Diagnostic::error(
                span,
                format!(
                    "this program needs more than {MAX_INSTANCES} instances of generic functions and types"
                ),
            )
            .label(format!("one more of {used} {needed}")),
            Too::Much(parts) => Diagnostic::error(
                span,
                format!(
                    "this program needs instances of generic functions and types whose type arguments have more than {MAX_TOTAL_PARTS} parts together"
                ),
            )
            .label(format!(
                "one more of {used} {needed}, with type arguments of {parts} {}",
                if parts == 1 { "part" } else { "parts" }
            )),
        };
        // Where there are too many, the way to one of them says little.
        let (mut story, more) = self.story(cx, way, if too_large { 4 } else { 2 });
        let told = way
            .iter()
            .filter(|(owner, _)| !self.is_lambda(*owner))
            .count()
            - more;
        if more > 0 {
            let steps = if more == 1 { "step" } else { "steps" };
            let place = match entered {
                Some(_) => "the place in the standard library that needs it",
                None => "this place",
            };
            story.push_str(&format!(", and so on for {more} more {steps} to {place}"));
        } else if told > 0 {
            story.push_str(if told == 1 {
                " needs it"
            } else {
                ", which needs it"
            });
        }
        if !story.is_empty() {
            d = d.note(story);
        }
        d.help(match too {
            Too::Large => "every list of type arguments is compiled as a function of its own, or described as a type of its own, and one this large cannot be; pass a value whose type does not grow at every step, such as a `List`",
            Too::Many => "every list of type arguments is compiled as a function of its own, or described as a type of its own; let fewer different types reach the generic code",
            Too::Much(_) => "every list of type arguments is compiled as a function of its own, or described as a type of its own, and each type counts as one part and each type inside it as another; let fewer or smaller types reach the generic code",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A type by its number is the type that `Ty::subst` makes, with the
    /// parts that it has, and it is held once however often it is made.
    #[test]
    fn a_type_is_held_once_and_is_what_it_was() {
        let param = |i: u32| Ty::Param(i, "T".into());
        let adt = |args: Vec<Ty>| Ty::Adt(AdtId(3), "Both".into(), args);
        let written = [
            Ty::Tuple(vec![param(0), Ty::Int, param(1)]),
            Ty::List(Box::new(Ty::Fn(
                vec![param(1), Ty::Str],
                Box::new(param(0)),
            ))),
            adt(vec![
                adt(vec![param(0), param(0)]),
                Ty::Tuple(vec![param(1)]),
            ]),
            Ty::Fn(Vec::new(), Box::new(Ty::Unit)),
            param(0),
            // A parameter that there is no argument for stays what it is.
            Ty::List(Box::new(param(2))),
        ];
        let mut types = Types::default();
        let mut args = vec![Ty::Int, Ty::List(Box::new(Ty::Str))];
        let mut numbers = vec![types.with(&args[0], &[]), types.with(&args[1], &[])];
        // Each round uses the types of the round before as arguments.
        for round in 0..6 {
            let before = types.shapes.len();
            let made: Vec<Ty> = written.iter().map(|t| t.subst(&args)).collect();
            let made_numbers: Vec<u32> = written.iter().map(|t| types.with(t, &numbers)).collect();
            for (ty, number) in made.iter().zip(&made_numbers) {
                assert_eq!(types.ty(*number), *ty);
                let mut parts = 0;
                count_parts(ty, usize::MAX, &mut parts);
                assert_eq!(types.parts[*number as usize], parts);
                // The same type again is the same number.
                assert_eq!(types.with(ty, &[]), *number);
            }
            // What is new is what is written, not what it is written of:
            // the parts of the arguments are there already.
            assert!(types.shapes.len() - before <= 16, "round {round}");
            args = vec![made[round % 3].clone(), made[(round + 1) % 3].clone()];
            numbers = vec![made_numbers[round % 3], made_numbers[(round + 1) % 3]];
        }
        let mut parts = 0;
        count_parts(&args[0], usize::MAX, &mut parts);
        assert!(parts > 500 && types.shapes.len() < 100, "{parts}");
    }
}
