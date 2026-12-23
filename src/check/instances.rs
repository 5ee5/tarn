//! Generic recursion that would never stop making instances (SPEC 5.7).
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

use std::collections::{HashMap, HashSet};

use super::Checker;
use crate::diag::Diagnostic;
use crate::hir::{AdtKind, ExprKind, FnId, Program};
use crate::source::Span;
use crate::types::{AdtId, Ty};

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

struct Arrow {
    from: usize,
    to: usize,
    grows: bool,
    site: usize,
}

struct Graph<'p> {
    program: &'p Program,
    sites: Vec<Site>,
    arrows: Vec<Arrow>,
    /// The number of the first type parameter of each function and type.
    fn_base: Vec<usize>,
    adt_base: Vec<usize>,
    /// The arrows that leave each point.
    out: Vec<Vec<usize>>,
}

impl<'a> Checker<'a> {
    /// Reports generic functions and types that would need endlessly many
    /// instances of themselves.
    pub(super) fn check_instances(&mut self) {
        let graph = Graph::new(&self.program);
        let found = graph.endless();
        let diags: Vec<Diagnostic> = found
            .iter()
            .map(|cycle| graph.report(self, cycle))
            .collect();
        for d in diags {
            self.err(d);
        }
    }
}

/// Calls `f` with every struct or enum type inside `ty`, and its arguments.
fn each_adt(ty: &Ty, f: &mut dyn FnMut(AdtId, &[Ty])) {
    match ty {
        Ty::List(t) => each_adt(t, f),
        Ty::Tuple(ts) => ts.iter().for_each(|t| each_adt(t, f)),
        Ty::Fn(ps, r) => {
            ps.iter().for_each(|t| each_adt(t, f));
            each_adt(r, f);
        }
        Ty::Adt(id, _, args) => {
            f(*id, args);
            args.iter().for_each(|t| each_adt(t, f));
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
            out: vec![Vec::new(); points],
        };
        g.collect();
        for (i, site) in g.sites.iter().enumerate() {
            let (user, used) = (g.params(site.user), g.params(site.used));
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
    /// lambdas, and the descriptions of the types it mentions.
    fn collect(&mut self) {
        let program = self.program;
        for (index, f) in program.fns.iter().enumerate() {
            if f.type_params.is_empty() {
                continue;
            }
            let user = Owner::Fn(FnId(index as u32));
            let mut held: HashSet<(AdtId, Vec<Ty>)> = HashSet::new();
            let mut sites = Vec::new();
            let mut hold = |ty: &Ty, span: Span, sites: &mut Vec<Site>| {
                each_adt(ty, &mut |id, args| {
                    if !args.is_empty() && held.insert((id, args.to_vec())) {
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
                        ExprKind::Lambda { func, .. } => sites.push(Site {
                            user,
                            used: Owner::Fn(*func),
                            args: self.own_args(user),
                            span: e.span,
                            how: How::Lambda,
                        }),
                        _ => {}
                    }
                    hold(&e.ty, e.span, &mut sites);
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
            }
            self.sites.append(&mut sites);
        }
        for (index, adt) in program.adts.iter().enumerate() {
            if adt.type_params.is_empty() {
                continue;
            }
            let id = AdtId(index as u32);
            let user = Owner::Adt(id);
            let mut fields: Vec<(&Ty, Span)> = Vec::new();
            match &adt.kind {
                AdtKind::Struct(fs) => fields.extend(fs.iter().map(|f| (&f.ty, f.span))),
                AdtKind::Enum(vs) => {
                    for v in vs {
                        fields.extend(v.fields.iter().map(|t| (t, v.span)));
                    }
                }
            }
            for (ty, span) in fields {
                each_adt(ty, &mut |used, args| {
                    self.sites.push(Site {
                        user,
                        used: Owner::Adt(used),
                        args: args.to_vec(),
                        span,
                        how: How::Holds,
                    });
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
        }
    }

    /// The points that can be reached from `start`, each with the arrow it
    /// was first reached by.
    fn reach(&self, start: usize) -> HashMap<usize, Option<usize>> {
        let mut seen: HashMap<usize, Option<usize>> = HashMap::new();
        seen.insert(start, None);
        let mut queue = std::collections::VecDeque::from([start]);
        while let Some(at) = queue.pop_front() {
            for &a in &self.out[at] {
                let to = self.arrows[a].to;
                if let std::collections::hash_map::Entry::Vacant(slot) = seen.entry(to) {
                    slot.insert(Some(a));
                    queue.push_back(to);
                }
            }
        }
        seen
    }

    /// The cycles to report, each as its arrows in order, the first of them
    /// a growing one. One per group of parameters that feed each other: the
    /// growing arrow that comes first in the source.
    fn endless(&self) -> Vec<Vec<usize>> {
        let mut growing: Vec<usize> = (0..self.arrows.len())
            .filter(|a| self.arrows[*a].grows)
            .collect();
        growing.sort_by_key(|a| {
            let span = self.sites[self.arrows[*a].site].span;
            (span.file.0, span.lo, *a)
        });
        let mut reported: HashSet<usize> = HashSet::new();
        let mut cycles = Vec::new();
        for first in growing {
            let arrow = &self.arrows[first];
            if reported.contains(&arrow.from) {
                continue;
            }
            let onward = self.reach(arrow.to);
            if !onward.contains_key(&arrow.from) {
                continue;
            }
            // The shortest way back, read from its end.
            let mut back = Vec::new();
            let mut at = arrow.from;
            while let Some(Some(a)) = onward.get(&at) {
                back.push(*a);
                at = self.arrows[*a].from;
            }
            back.push(first);
            back.reverse();
            // Everything that both reaches this arrow and is reached from
            // it has the same fault and is not reported again.
            reported.extend(
                onward
                    .keys()
                    .filter(|p| self.reach(**p).contains_key(&arrow.from))
                    .copied(),
            );
            reported.insert(arrow.from);
            cycles.push(back);
        }
        cycles
    }

    fn is_lambda(&self, owner: Owner) -> bool {
        matches!(owner, Owner::Fn(f) if self.program.fns[f.0 as usize].name == "<lambda>")
    }

    /// An instance as it is shown: `grow[(T, T)]`, `Stack[T].push[U]`.
    fn show(&self, cx: &Checker, owner: Owner, args: &[Ty]) -> String {
        let list = |args: &[Ty]| {
            if args.is_empty() {
                String::new()
            } else {
                let shown: Vec<String> = args.iter().map(|t| t.to_string()).collect();
                format!("[{}]", shown.join(", "))
            }
        };
        match owner {
            Owner::Adt(id) => {
                let name = self.program.adts[id.0 as usize].name.as_str();
                Ty::Adt(id, name.into(), args.to_vec()).to_string()
            }
            Owner::Fn(f) => {
                let name = &self.program.fns[f.0 as usize].name;
                let of_owner = cx
                    .sigs
                    .get(f.0 as usize)
                    .map_or(0, |s| s.owner_params)
                    .min(args.len());
                match name.split_once('.') {
                    Some((owner, method)) if of_owner > 0 => format!(
                        "{owner}{}.{method}{}",
                        list(&args[..of_owner]),
                        list(&args[of_owner..])
                    ),
                    _ => format!("{name}{}", list(args)),
                }
            }
        }
    }

    fn name(&self, owner: Owner) -> &'p str {
        match owner {
            Owner::Fn(f) => &self.program.fns[f.0 as usize].name,
            Owner::Adt(a) => &self.program.adts[a.0 as usize].name,
        }
    }

    fn report(&self, cx: &Checker, cycle: &[usize]) -> Diagnostic {
        let first = &self.arrows[cycle[0]];
        let sites: Vec<&Site> = cycle
            .iter()
            .map(|a| &self.sites[self.arrows[*a].site])
            .collect();

        // Who takes part, without the lambdas: they belong to the function
        // they are written in, which is on the cycle too.
        let mut names: Vec<&str> = Vec::new();
        for site in &sites {
            if !self.is_lambda(site.user) && !names.contains(&self.name(site.user)) {
                names.push(self.name(site.user));
            }
        }
        let types_only = sites.iter().all(|s| matches!(s.user, Owner::Adt(_)));
        let calls_only = sites
            .iter()
            .all(|s| matches!(s.how, How::Calls | How::Lambda));
        let (verb, verbs) = match (types_only, calls_only) {
            (true, _) => ("contain", "contains"),
            (false, true) => ("call", "calls"),
            (false, false) => ("use", "uses"),
        };
        let quoted: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
        let message = match quoted.as_slice() {
            [one] => format!("{one} {verbs} itself with a type that grows every time"),
            [init @ .., last] => format!(
                "{} and {last} {verb} each other with a type that grows every time",
                init.join(", ")
            ),
            [] => "a type grows every time round this recursion".to_string(),
        };

        // What happens at the growing place.
        let site = sites[0];
        let from = &self.params(site.user)[first.from - self.point(site.user, 0)];
        let arg = &site.args[first.to - self.point(site.used, 0)];
        let mut d =
            Diagnostic::error(site.span, message).label(format!("`{from}` becomes `{arg}` here"));

        // The other places on the way round. One place can be on the way
        // twice, for two parameters.
        let mut shown = vec![site.span];
        for other in sites.iter().skip(1).filter(|s| s.how != How::Lambda) {
            if shown.contains(&other.span) || shown.len() > 3 {
                continue;
            }
            shown.push(other.span);
            let who = if self.is_lambda(other.user) {
                "a lambda".to_string()
            } else {
                format!("`{}`", self.name(other.user))
            };
            let what = match other.how {
                How::Calls => "calls",
                How::Names | How::Lambda => "uses",
                How::Holds => "contains",
            };
            d = d.note_at(
                other.span,
                format!("and {who} {what} `{}` here", self.name(other.used)),
            );
        }

        // The instances, starting from a function or type that has a name
        // and going round until the growth shows.
        let start = sites
            .iter()
            .position(|s| !self.is_lambda(s.user))
            .unwrap_or(0);
        let mut args = self.own_args(sites[start].user);
        let mut chain = vec![self.show(cx, sites[start].user, &args)];
        'rounds: for round in 0..2 {
            for step in 0..sites.len() {
                let site = sites[(start + step) % sites.len()];
                args = site.args.iter().map(|t| t.subst(&args)).collect();
                if self.is_lambda(site.used) {
                    continue;
                }
                chain.push(self.show(cx, site.used, &args));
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
}
