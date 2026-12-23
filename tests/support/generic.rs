//! Families of generic functions, or of generic types, that use each other
//! with type arguments built from their own parameters: the input for
//! testing the rule against endless instances (SPEC 5.7).
//!
//! `fn g0[A, B](...)` may call `g1(.., [a], b)`: `g1` with `List[A]` and
//! `B`. Whether a family needs endlessly many instances is decided here by
//! doing what the native backend does, making the instances one after
//! another, and seeing whether the types keep getting deeper. That knows
//! nothing of the checker's rule, so the two can be compared.

use std::collections::{HashMap, HashSet};

use super::Rng;

/// A type written inside a function or type of the family, from its own
/// type parameters.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Arg {
    Param(usize),
    Int,
    Str,
    List(Box<Arg>),
    Opt(Box<Arg>),
    Pair(Box<Arg>, Box<Arg>),
    Wrap(Box<Arg>),
    /// A function that returns the type.
    Fun(Box<Arg>),
}

/// Where a type has another in a field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Behind {
    /// `S1[..]?`: a description of the type needs one of the other.
    Nothing,
    /// `fn() -> S1[..]`: the description of a function type needs nothing.
    Fn,
    /// `Tag[S1[..]]`, where `Tag` has no field of its parameter's type: the
    /// description of the tag needs none of what it is a tag of.
    Tag,
}

/// How a function uses another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    Call,
    /// The call is in a lambda.
    Lambda,
    /// The function is used as a value and called through it.
    Value,
}

#[derive(Clone, Debug)]
pub struct Use {
    pub item: usize,
    pub args: Vec<Arg>,
    pub how: How,
    /// For a type's use of a type.
    pub behind: Behind,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub params: usize,
    pub uses: Vec<Use>,
    /// For a type: an enum, not a struct.
    pub is_enum: bool,
}

#[derive(Clone, Debug)]
pub struct Family {
    /// Types that contain each other, not functions that call each other.
    pub types: bool,
    pub items: Vec<Item>,
}

const PARAMS: [&str; 2] = ["A", "B"];
const VALUES: [&str; 2] = ["a", "b"];

impl Arg {
    fn random(rng: &mut Rng, params: usize, depth: u32) -> Arg {
        let roll = rng.below(100);
        if depth == 0 || roll < 45 {
            return match rng.below(8) {
                0 => Arg::Int,
                1 => Arg::Str,
                _ => Arg::Param(rng.below(params)),
            };
        }
        let mut inner = || Box::new(Arg::random(rng, params, depth - 1));
        match roll % 5 {
            0 => Arg::List(inner()),
            1 => Arg::Opt(inner()),
            2 => Arg::Pair(inner(), inner()),
            3 => Arg::Fun(inner()),
            _ => Arg::Wrap(inner()),
        }
    }

    fn is_plain(&self) -> bool {
        matches!(self, Arg::Param(_) | Arg::Int | Arg::Str)
    }

    /// The type as Tarn writes it.
    pub fn ty(&self) -> String {
        match self {
            Arg::Param(i) => PARAMS[*i].to_string(),
            Arg::Int => "Int".to_string(),
            Arg::Str => "Str".to_string(),
            Arg::List(t) => format!("List[{}]", t.ty()),
            // `fn() -> A?` would be a function that returns an option.
            Arg::Opt(t) if matches!(**t, Arg::Fun(_)) => format!("({})?", t.ty()),
            Arg::Opt(t) => format!("{}?", t.ty()),
            Arg::Pair(a, b) => format!("({}, {})", a.ty(), b.ty()),
            Arg::Wrap(t) => format!("Wrap[{}]", t.ty()),
            Arg::Fun(t) => format!("fn() -> {}", t.ty()),
        }
    }

    /// A value of the type, inside a function of the family, which has an
    /// `a: A`, a `b: B` and an `n: Int`.
    fn value(&self) -> String {
        match self {
            Arg::Param(i) => VALUES[*i].to_string(),
            Arg::Int => "n".to_string(),
            Arg::Str => "\"s\"".to_string(),
            Arg::List(t) => format!("[{}]", t.value()),
            Arg::Opt(t) => format!("Some({})", t.value()),
            Arg::Pair(a, b) => format!("({}, {})", a.value(), b.value()),
            Arg::Wrap(t) => format!("Wrap(item: {})", t.value()),
            Arg::Fun(t) => format!("(fn() => {})", t.value()),
        }
    }

    /// The type with the parameters replaced.
    fn subst(&self, with: &[Arg]) -> Arg {
        match self {
            Arg::Param(i) => with[*i].clone(),
            Arg::Int => Arg::Int,
            Arg::Str => Arg::Str,
            Arg::List(t) => Arg::List(Box::new(t.subst(with))),
            Arg::Opt(t) => Arg::Opt(Box::new(t.subst(with))),
            Arg::Pair(a, b) => Arg::Pair(Box::new(a.subst(with)), Box::new(b.subst(with))),
            Arg::Wrap(t) => Arg::Wrap(Box::new(t.subst(with))),
            Arg::Fun(t) => Arg::Fun(Box::new(t.subst(with))),
        }
    }

    /// A value of a type without parameters, anywhere.
    fn literal(&self) -> String {
        match self {
            Arg::Param(_) | Arg::Int => "7".to_string(),
            Arg::Str => "\"s\"".to_string(),
            Arg::List(t) => format!("[{}]", t.literal()),
            Arg::Opt(t) => format!("Some({})", t.literal()),
            Arg::Pair(a, b) => format!("({}, {})", a.literal(), b.literal()),
            Arg::Wrap(t) => format!("Wrap(item: {})", t.literal()),
            Arg::Fun(t) => format!("(fn() => {})", t.literal()),
        }
    }
}

/// Types without parameters, each kept once: a type that doubles at every
/// step is still one number.
#[derive(Default)]
struct Table {
    ids: HashMap<Node, usize>,
    depth: Vec<usize>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Node {
    Atom(usize),
    Int,
    Str,
    List(usize),
    Opt(usize),
    Pair(usize, usize),
    Wrap(usize),
    Fun(usize),
}

impl Table {
    fn intern(&mut self, node: Node) -> usize {
        if let Some(id) = self.ids.get(&node) {
            return *id;
        }
        let depth = match &node {
            Node::Atom(_) | Node::Int | Node::Str => 0,
            Node::List(t) | Node::Opt(t) | Node::Wrap(t) | Node::Fun(t) => self.depth[*t] + 1,
            Node::Pair(a, b) => self.depth[*a].max(self.depth[*b]) + 1,
        };
        self.depth.push(depth);
        self.ids.insert(node, self.depth.len() - 1);
        self.depth.len() - 1
    }

    fn ground(&mut self, arg: &Arg, with: &[usize]) -> usize {
        match arg {
            Arg::Param(i) => with[*i],
            Arg::Int => self.intern(Node::Int),
            Arg::Str => self.intern(Node::Str),
            Arg::List(t) => {
                let t = self.ground(t, with);
                self.intern(Node::List(t))
            }
            Arg::Opt(t) => {
                let t = self.ground(t, with);
                self.intern(Node::Opt(t))
            }
            Arg::Wrap(t) => {
                let t = self.ground(t, with);
                self.intern(Node::Wrap(t))
            }
            Arg::Fun(t) => {
                let t = self.ground(t, with);
                self.intern(Node::Fun(t))
            }
            Arg::Pair(a, b) => {
                let (a, b) = (self.ground(a, with), self.ground(b, with));
                self.intern(Node::Pair(a, b))
            }
        }
    }
}

impl Family {
    /// A family for the seed; it may or may not be endless.
    pub fn random(rng: &mut Rng) -> Family {
        let types = rng.chance(35);
        let count = rng.range(1, 3);
        let params: Vec<usize> = (0..count).map(|_| rng.range(1, 2)).collect();
        let items = (0..count)
            .map(|i| {
                let uses = (0..rng.range(usize::from(i == 0), 2))
                    .map(|_| {
                        let item = rng.below(count);
                        Use {
                            item,
                            args: (0..params[item])
                                .map(|_| Arg::random(rng, params[i], 2))
                                .collect(),
                            how: *rng.pick(&[How::Call, How::Call, How::Lambda, How::Value]),
                            behind: if types {
                                *rng.pick(&[
                                    Behind::Nothing,
                                    Behind::Nothing,
                                    Behind::Nothing,
                                    Behind::Fn,
                                    Behind::Tag,
                                ])
                            } else {
                                Behind::Nothing
                            },
                        }
                    })
                    .collect();
                Item {
                    params: params[i],
                    uses,
                    is_enum: rng.chance(50),
                }
            })
            .collect();
        Family { types, items }
    }

    /// A family that needs only finitely many instances: a random one, with
    /// growing type arguments made plain until it does.
    pub fn finite(rng: &mut Rng) -> Family {
        let mut family = Family::random(rng);
        while family.endless() {
            let growing: Vec<(usize, usize, usize)> = family
                .items
                .iter()
                .enumerate()
                .flat_map(|(i, item)| {
                    item.uses.iter().enumerate().flat_map(move |(u, used)| {
                        used.args
                            .iter()
                            .enumerate()
                            .filter(|(_, arg)| !arg.is_plain())
                            .map(move |(a, _)| (i, u, a))
                    })
                })
                .collect();
            let (i, u, a) = *rng.pick(&growing);
            let params = family.items[i].params;
            family.items[i].uses[u].args[a] = Arg::random(rng, params, 0);
        }
        family
    }

    /// Whether the family needs endlessly many instances: found by making
    /// them, from every function or type with its own parameters, until
    /// nothing new comes or a type has grown deeper than any finite family
    /// of this size can make it (three items of two parameters, arguments
    /// two levels deep: at most twelve levels).
    pub fn endless(&self) -> bool {
        let mut table = Table::default();
        let mut seen: HashSet<(usize, Vec<usize>)> = HashSet::new();
        let mut work = Vec::new();
        for (i, item) in self.items.iter().enumerate() {
            let own: Vec<usize> = (0..item.params)
                .map(|p| table.intern(Node::Atom(p)))
                .collect();
            seen.insert((i, own.clone()));
            work.push((i, own));
        }
        while let Some((i, with)) = work.pop() {
            for used in &self.items[i].uses {
                // What a description of the type does not go through is
                // not needed for it.
                if self.types && used.behind != Behind::Nothing {
                    continue;
                }
                let args: Vec<usize> = used.args.iter().map(|a| table.ground(a, &with)).collect();
                if args.iter().any(|a| table.depth[*a] > 30) {
                    return true;
                }
                if seen.insert((used.item, args.clone())) {
                    work.push((used.item, args));
                }
            }
            assert!(
                seen.len() < 100_000,
                "a family with this many instances was not expected: {self:?}"
            );
        }
        false
    }

    fn name(&self, i: usize) -> String {
        match (self.types, self.items[i].is_enum) {
            (false, _) => format!("g{i}"),
            (true, false) => format!("S{i}"),
            (true, true) => format!("E{i}"),
        }
    }

    fn head(&self, i: usize) -> String {
        format!(
            "{}[{}]",
            self.name(i),
            PARAMS[..self.items[i].params].join(", ")
        )
    }

    /// The declarations of the family, and of `Wrap` and `Tag`, which they
    /// may use.
    pub fn declarations(&self) -> String {
        let mut out =
            String::from("struct Wrap[T] {\n  item: T\n}\n\nstruct Tag[T] {\n  id: Int\n}\n\n");
        for (i, item) in self.items.iter().enumerate() {
            let head = self.head(i);
            if !self.types {
                let params: Vec<String> = (0..item.params)
                    .map(|p| format!("{}: {}", VALUES[p], PARAMS[p]))
                    .collect();
                let own: Vec<String> = (0..item.params)
                    .map(|p| format!("{{{}}}", VALUES[p]))
                    .collect();
                let own = own.join(" ");
                out += &format!("fn {head}(n: Int, {}) -> Str {{\n", params.join(", "));
                out += &format!("  if n <= 0 {{\n    return \"{own}\"\n  }}\n");
                let mut results = String::new();
                for (u, used) in item.uses.iter().enumerate() {
                    let callee = self.name(used.item);
                    let values: Vec<String> = used.args.iter().map(Arg::value).collect();
                    let call = |f: &str| format!("{f}(n - 1, {})", values.join(", "));
                    match used.how {
                        How::Call => out += &format!("  let r{u} = {}\n", call(&callee)),
                        How::Lambda => {
                            out += &format!("  let k{u} = fn() => {}\n", call(&callee));
                            out += &format!("  let r{u} = k{u}()\n");
                        }
                        How::Value => {
                            let types: Vec<String> = used.args.iter().map(Arg::ty).collect();
                            out += &format!(
                                "  let f{u}: fn(Int, {}) -> Str = {callee}\n",
                                types.join(", ")
                            );
                            out += &format!("  let r{u} = {}\n", call(&format!("f{u}")));
                        }
                    }
                    results += &format!(" + r{u}");
                }
                out += &format!("  \"{}<{own}> \"{results}\n}}\n\n", self.name(i));
            } else if item.is_enum {
                out += &format!("enum {head} {{\n");
                out += &format!("  E{i}End({})\n", PARAMS[..item.params].join(", "));
                for (u, used) in item.uses.iter().enumerate() {
                    out += &format!("  E{i}U{u}({})\n", self.field(used, false));
                }
                out += "}\n\n";
            } else {
                out += &format!("struct {head} {{\n");
                for p in 0..item.params {
                    out += &format!("  {}: {}\n", VALUES[p], PARAMS[p]);
                }
                for (u, used) in item.uses.iter().enumerate() {
                    out += &format!("  u{u}: {}\n", self.field(used, true));
                }
                out += "}\n\n";
            }
        }
        out
    }

    /// The type a use stands for: `S1[List[A], B]`.
    fn instance(&self, used: &Use) -> String {
        let args: Vec<String> = used.args.iter().map(Arg::ty).collect();
        format!("{}[{}]", self.name(used.item), args.join(", "))
    }

    /// The type of the field that holds a use.
    fn field(&self, used: &Use, optional: bool) -> String {
        let instance = self.instance(used);
        match used.behind {
            Behind::Nothing if optional => format!("{instance}?"),
            Behind::Nothing => instance,
            Behind::Fn => format!("fn() -> {instance}"),
            Behind::Tag => format!("Tag[{instance}]"),
        }
    }

    /// A value of a type of the family, `fuel` levels deep.
    fn build(&self, i: usize, with: &[Arg], fuel: usize) -> String {
        let item = &self.items[i];
        let own: Vec<String> = with.iter().map(Arg::literal).collect();
        let inner = |used: &Use| {
            let args: Vec<Arg> = used.args.iter().map(|a| a.subst(with)).collect();
            match used.behind {
                Behind::Nothing => self.build(used.item, &args, fuel - 1),
                Behind::Fn => format!("fn() => {}", self.build(used.item, &args, fuel - 1)),
                Behind::Tag => "Tag(id: 7)".to_string(),
            }
        };
        if item.is_enum {
            if fuel == 0 || item.uses.is_empty() {
                return format!("E{i}End({})", own.join(", "));
            }
            let u = fuel % item.uses.len();
            return format!("E{i}U{u}({})", inner(&item.uses[u]));
        }
        let mut fields: Vec<String> = (0..item.params)
            .map(|p| format!("{}: {}", VALUES[p], own[p]))
            .collect();
        for (u, used) in item.uses.iter().enumerate() {
            let value = match used.behind {
                Behind::Nothing if fuel == 0 => "None".to_string(),
                Behind::Nothing => format!("Some({})", inner(used)),
                Behind::Fn if fuel == 0 => "fn() => panic(\"the end\")".to_string(),
                Behind::Fn | Behind::Tag => inner(used),
            };
            fields.push(format!("u{u}: {value}"));
        }
        format!("{}({})", self.name(i), fields.join(", "))
    }

    /// Statements for a `main` with a world `w` that use every function or
    /// type of the family and print what comes of it. Only for a family
    /// that is not endless.
    pub fn statements(&self) -> String {
        let ground = [Arg::Int, Arg::Str];
        let mut out = String::new();
        for (i, item) in self.items.iter().enumerate() {
            let with = &ground[..item.params];
            if self.types {
                let types: Vec<String> = with.iter().map(Arg::ty).collect();
                out += &format!(
                    "  let t{i}: {}[{}] = {}\n  w.out.print(\"{{t{i}}}\")\n",
                    self.name(i),
                    types.join(", "),
                    self.build(i, with, 3)
                );
            } else {
                let values: Vec<String> = with.iter().map(Arg::literal).collect();
                out += &format!(
                    "  w.out.print({}(3, {}))\n",
                    self.name(i),
                    values.join(", ")
                );
            }
        }
        out
    }

    /// A whole program around the family.
    pub fn program(&self, with_main_body: bool) -> String {
        let body = if with_main_body {
            self.statements()
        } else {
            String::new()
        };
        format!("{}fn main(w: World) {{\n{body}}}\n", self.declarations())
    }
}
