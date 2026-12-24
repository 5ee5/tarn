//! Random `match` expressions over types with few values, and what is true
//! of them, found by trying every value (SPEC 7.5 and 8).
//!
//! The checker answers two questions about a `match` without trying
//! anything: whether an arm can be reached, and whether a value is left
//! over. Its method takes shortcuts, and a shortcut that is wrong gives a
//! wrong answer for some arrangement of arms and no crash. So here the
//! arms are random, and the answers are worked out again the slow way.
//!
//! Every value is tried, and three kinds of type need a word on what that
//! is:
//!
//! - a number or a string has more values than can be tried. The arms
//!   here are written with a few literals, and one value more that no arm
//!   names stands for all the others ([`OTHER_INT`], [`OTHER_STR`]);
//! - an enum without variants has no value. For the question whether an
//!   arm can be reached it has one all the same, which only `_` and a
//!   name match ([`Value::Nothing`]): an arm for a type without values
//!   counts as one that can be reached (SPEC 8);
//! - a variant with a field of such a type has no value either, nor has a
//!   tuple with such an element, and still each is a case that a `match`
//!   must name: an enum without variants gets no special treatment, and a
//!   `Result[Int, Void]` needs its `Err(_)` arm (SPEC 8). It is one case
//!   ([`Value::Hollow`]). An arm takes it with `_` or a name, or by
//!   naming the variant or writing the tuple, and then whatever the arm
//!   says of what is inside and of what follows: there is no value in
//!   there for the rest to go with. (This is what the checker's method
//!   comes to when it gets to a column without constructors: nothing is
//!   missing there. It gets there only through a pattern that opens the
//!   variant or the tuple.)

use super::Rng;

/// A type whose values can all be listed.
#[derive(Clone)]
pub enum Kind {
    Bool,
    Int,
    Str,
    /// `enum E { A, B(Bool), C(Bool, Bool) }`.
    E,
    /// `enum Void {}`.
    Void,
    /// `enum H[X, Y] { L(X), M(Y) }`: the types of its fields depend on
    /// its type arguments.
    H(Box<Kind>, Box<Kind>),
    Option(Box<Kind>),
    Tuple(Vec<Kind>),
}

#[derive(Clone, PartialEq, Debug)]
pub enum Value {
    Bool(bool),
    Int(i64),
    Str(&'static str),
    /// A variant of `E`, `H` or `Option`, by its name.
    Variant(&'static str, Vec<Value>),
    Tuple(Vec<Value>),
    /// What stands for a value of a type that has none, where the question
    /// is whether an arm can be reached.
    Nothing,
    /// A variant with a field of a type that has no values, by its name,
    /// or a tuple with such an element (`"()"`), where the question is
    /// whether every case is matched.
    Hollow(&'static str),
}

#[derive(Clone, Debug)]
pub enum Pattern {
    Wild,
    Name(usize),
    Bool(bool),
    Int(i64),
    Str(&'static str),
    Variant(&'static str, Vec<Pattern>),
    Tuple(Vec<Pattern>),
    Or(Vec<Pattern>),
}

pub struct Arm {
    pub pattern: Pattern,
    pub guarded: bool,
}

pub struct Match {
    pub kind: Kind,
    pub arms: Vec<Arm>,
}

pub const DECLARATIONS: &str = "enum E {\n  A\n  B(Bool)\n  C(Bool, Bool)\n}\n\nenum Void {}\n\nenum H[X, Y] {\n  L(X)\n  M(Y)\n}\n\n";

/// The numbers and strings that patterns are written with, and the value
/// of each type that no pattern is written with.
const INTS: [i64; 3] = [0, 1, -1];
pub const OTHER_INT: i64 = 7;
const STRS: [&str; 2] = ["a", "b"];
pub const OTHER_STR: &str = "z";

/// The variants of `E`, `H` and `Option`, with the types of their fields.
fn variants(kind: &Kind) -> Vec<(&'static str, Vec<Kind>)> {
    match kind {
        Kind::E => vec![
            ("A", Vec::new()),
            ("B", vec![Kind::Bool]),
            ("C", vec![Kind::Bool, Kind::Bool]),
        ],
        Kind::H(x, y) => vec![("L", vec![(**x).clone()]), ("M", vec![(**y).clone()])],
        Kind::Option(inner) => vec![("None", Vec::new()), ("Some", vec![(**inner).clone()])],
        _ => Vec::new(),
    }
}

/// What a type argument is: often a type without values.
fn argument(rng: &mut Rng) -> Kind {
    match rng.below(6) {
        0 | 1 => Kind::Void,
        2 | 3 => Kind::Bool,
        4 => Kind::Int,
        _ => Kind::E,
    }
}

/// Every list with one of `items[0]`, one of `items[1]` and so on.
fn lists(items: Vec<Vec<Value>>) -> Vec<Vec<Value>> {
    let mut lists = vec![Vec::new()];
    for values in items {
        lists = lists
            .iter()
            .flat_map(|list: &Vec<Value>| {
                values.iter().map(move |v| {
                    let mut list = list.clone();
                    list.push(v.clone());
                    list
                })
            })
            .collect();
    }
    lists
}

impl Kind {
    pub fn text(&self) -> String {
        match self {
            Kind::Bool => "Bool".to_string(),
            Kind::Int => "Int".to_string(),
            Kind::Str => "Str".to_string(),
            Kind::E => "E".to_string(),
            Kind::Void => "Void".to_string(),
            Kind::H(x, y) => format!("H[{}, {}]", x.text(), y.text()),
            Kind::Option(inner) => format!("Option[{}]", inner.text()),
            Kind::Tuple(items) => {
                let items: Vec<String> = items.iter().map(Kind::text).collect();
                format!("({})", items.join(", "))
            }
        }
    }

    /// The values of a type that has only values of its own.
    fn plain(&self) -> Option<Vec<Value>> {
        Some(match self {
            Kind::Bool => vec![Value::Bool(true), Value::Bool(false)],
            Kind::Int => (INTS.iter().chain([&OTHER_INT]))
                .map(|i| Value::Int(*i))
                .collect(),
            Kind::Str => (STRS.iter().chain([&OTHER_STR]))
                .map(|s| Value::Str(s))
                .collect(),
            _ => return None,
        })
    }

    /// Every value of the type, for the question whether an arm can be
    /// reached: a type without values has [`Value::Nothing`].
    pub fn values(&self) -> Vec<Value> {
        if let Some(plain) = self.plain() {
            return plain;
        }
        let all = |kinds: &[Kind]| lists(kinds.iter().map(Kind::values).collect());
        match self {
            Kind::Void => vec![Value::Nothing],
            Kind::Tuple(items) => all(items).into_iter().map(Value::Tuple).collect(),
            _ => variants(self)
                .into_iter()
                .flat_map(|(name, fields)| {
                    (all(&fields).into_iter()).map(move |list| Value::Variant(name, list))
                })
                .collect(),
        }
    }

    /// Every case of the type, for the question whether a `match` covers
    /// every case: an enum without variants has none, and a variant or a
    /// tuple with one inside is one case, [`Value::Hollow`].
    pub fn cases(&self) -> Vec<Value> {
        if let Some(plain) = self.plain() {
            return plain;
        }
        let all = |kinds: &[Kind]| lists(kinds.iter().map(Kind::cases).collect());
        match self {
            Kind::Void => Vec::new(),
            Kind::Tuple(items) => {
                let lists = all(items);
                if lists.is_empty() {
                    return vec![Value::Hollow("()")];
                }
                lists.into_iter().map(Value::Tuple).collect()
            }
            _ => variants(self)
                .into_iter()
                .flat_map(|(name, fields)| {
                    let lists = all(&fields);
                    if lists.is_empty() {
                        return vec![Value::Hollow(name)];
                    }
                    (lists.into_iter())
                        .map(|list| Value::Variant(name, list))
                        .collect()
                })
                .collect(),
        }
    }

    /// A tuple for [`Match::twins`], and the column under whose
    /// constructors the arms are written: a type with more than one, and
    /// often one whose constructors have fields of different types, of
    /// which the first has no values. The other columns are numbers and
    /// strings more often than anywhere else.
    fn for_twins(rng: &mut Rng) -> (Vec<Kind>, usize) {
        let column = match rng.below(20) {
            0..=5 => Kind::Bool,
            6..=10 => {
                let other = [Kind::Bool, Kind::Int, Kind::E];
                Kind::H(Box::new(Kind::Void), Box::new(rng.pick(&other).clone()))
            }
            11 | 12 => Kind::H(Box::new(argument(rng)), Box::new(argument(rng))),
            13..=15 => Kind::E,
            16 | 17 => Kind::Option(Box::new(Kind::Bool)),
            _ => Kind::Option(Box::new(argument(rng))),
        };
        let mut items: Vec<Kind> = (0..rng.range(1, 3))
            .map(|i| match rng.below(10) {
                0..=3 if i == 0 => Kind::Int,
                4..=7 if i == 0 => Kind::Str,
                0 | 1 => Kind::Int,
                2 | 3 => Kind::Str,
                4..=7 => Kind::Bool,
                8 => Kind::E,
                _ => Kind::Option(Box::new(Kind::Bool)),
            })
            .collect();
        // The first column more often than another: what is the same
        // under two constructors is what follows them.
        let at = match rng.chance(50) {
            true => 0,
            false => rng.below(items.len() + 1),
        };
        items.insert(at, column);
        (items, at)
    }

    /// A random type with at most a few thousand values.
    pub fn random(rng: &mut Rng) -> Kind {
        fn small(rng: &mut Rng) -> Kind {
            match rng.below(16) {
                0..=4 => Kind::Bool,
                5 | 6 => Kind::E,
                7 => Kind::Option(Box::new(Kind::Bool)),
                8 => Kind::Option(Box::new(Kind::E)),
                9 | 10 => Kind::Int,
                11 => Kind::Str,
                12 => Kind::Option(Box::new(argument(rng))),
                _ => Kind::H(Box::new(argument(rng)), Box::new(argument(rng))),
            }
        }
        match rng.below(10) {
            0 => small(rng),
            1 => Kind::Option(Box::new(Kind::Tuple(vec![small(rng), small(rng)]))),
            // Many columns of two values are what the method is slow for.
            2 | 3 => Kind::Tuple(vec![Kind::Bool; rng.range(4, 10)]),
            _ => {
                let mut items = Vec::new();
                let mut count = 1;
                for _ in 0..rng.range(2, 5) {
                    let item = match rng.below(24) {
                        0..=2 => Kind::Tuple(vec![small(rng), small(rng)]),
                        // No value of the tuple, then.
                        3 => Kind::Tuple(vec![small(rng), Kind::Void]),
                        4 => Kind::Void,
                        _ => small(rng),
                    };
                    count *= item.values().len();
                    if count > 3000 {
                        items.push(Kind::Bool);
                    } else {
                        items.push(item);
                    }
                }
                Kind::Tuple(items)
            }
        }
    }
}

/// Whether a row of patterns takes a row of values or cases, the first
/// with the first and so on, as the arms of a `match` are tried. With
/// `named`, a pattern is one that a message names as not matched, and
/// stands for nothing but what it says.
fn takes(patterns: &[&Pattern], values: &[&Value], named: bool) -> bool {
    let (Some((pattern, more)), Some((value, others))) =
        (patterns.split_first(), values.split_first())
    else {
        return patterns.is_empty() && values.is_empty();
    };
    // What is inside the first, and then the others.
    let inside = |ps: &[Pattern], vs: &[Value]| {
        let patterns: Vec<&Pattern> = ps.iter().chain(more.iter().copied()).collect();
        let values: Vec<&Value> = vs.iter().chain(others.iter().copied()).collect();
        ps.len() == vs.len() && takes(&patterns, &values, named)
    };
    match (pattern, value) {
        (Pattern::Or(alternatives), _) => alternatives.iter().any(|alternative| {
            let patterns: Vec<&Pattern> = [alternative]
                .into_iter()
                .chain(more.iter().copied())
                .collect();
            takes(&patterns, values, named)
        }),
        (Pattern::Wild | Pattern::Name(_), _) => takes(more, others, named),
        (Pattern::Bool(a), Value::Bool(b)) => a == b && takes(more, others, named),
        (Pattern::Int(a), Value::Int(b)) => a == b && takes(more, others, named),
        (Pattern::Str(a), Value::Str(b)) => a == b && takes(more, others, named),
        // An arm that names a variant without values, or writes a tuple
        // without values, takes the case, and nothing that it says after
        // that is asked for.
        (Pattern::Variant(a, _), Value::Hollow(b)) => {
            a == b && (!named || takes(more, others, named))
        }
        (Pattern::Tuple(_), Value::Hollow(b)) => {
            *b == "()" && (!named || takes(more, others, named))
        }
        (Pattern::Variant(a, ps), Value::Variant(b, vs)) => a == b && inside(ps, vs),
        (Pattern::Tuple(ps), Value::Tuple(vs)) => inside(ps, vs),
        _ => false,
    }
}

impl Pattern {
    pub fn text(&self) -> String {
        let list = |items: &[Pattern], between: &str| {
            let items: Vec<String> = items.iter().map(Pattern::text).collect();
            items.join(between)
        };
        match self {
            Pattern::Wild => "_".to_string(),
            Pattern::Name(n) => format!("n{n}"),
            Pattern::Bool(b) => b.to_string(),
            Pattern::Int(i) => i.to_string(),
            Pattern::Str(s) => format!("\"{s}\""),
            Pattern::Variant(name, fields) if fields.is_empty() => name.to_string(),
            Pattern::Variant(name, fields) => format!("{name}({})", list(fields, ", ")),
            Pattern::Tuple(items) => format!("({})", list(items, ", ")),
            Pattern::Or(alternatives) => list(alternatives, " | "),
        }
    }

    /// Whether the pattern of an arm takes a value, or a case.
    pub fn matches(&self, value: &Value) -> bool {
        takes(&[self], &[value], false)
    }

    /// Whether a pattern that a message names as not matched
    /// ([`Pattern::named`]) stands for a case.
    pub fn stands_for(&self, case: &Value) -> bool {
        takes(&[self], &[case], true)
    }

    /// A pattern that a message names as not matched, as it is meant: a
    /// `_` in the place of a number or a string is one that no arm names,
    /// not any number.
    pub fn named(&self, kind: &Kind) -> Pattern {
        let all = |patterns: &[Pattern], kinds: &[Kind]| {
            (patterns.iter().zip(kinds))
                .map(|(p, k)| p.named(k))
                .collect()
        };
        match (self, kind) {
            (Pattern::Wild, Kind::Int) => Pattern::Int(OTHER_INT),
            (Pattern::Wild, Kind::Str) => Pattern::Str(OTHER_STR),
            (Pattern::Tuple(items), Kind::Tuple(kinds)) => Pattern::Tuple(all(items, kinds)),
            (Pattern::Variant(name, fields), _) => {
                let kinds = (variants(kind).into_iter())
                    .find(|(variant, _)| variant == name)
                    .map_or(Vec::new(), |(_, kinds)| kinds);
                Pattern::Variant(name, all(fields, &kinds))
            }
            _ => self.clone(),
        }
    }

    /// A random pattern for a type. `names` counts the names given so far,
    /// and is `None` where a name may not be bound: in an alternative.
    fn random(rng: &mut Rng, kind: &Kind, names: &mut Option<usize>, depth: usize) -> Pattern {
        let wild = match kind {
            Kind::Tuple(_) if depth == 0 => 10,
            Kind::Void => 100,
            Kind::Bool | Kind::Int | Kind::Str => 55,
            _ => 35,
        };
        if rng.chance(wild) {
            return match names {
                Some(n) if rng.chance(20) => {
                    *n += 1;
                    Pattern::Name(*n)
                }
                _ => Pattern::Wild,
            };
        }
        if depth < 3 && rng.chance(8) {
            let mut none = None;
            let alternatives = (0..rng.range(2, 3))
                .map(|_| Pattern::random(rng, kind, &mut none, depth + 1))
                .collect();
            return Pattern::Or(alternatives);
        }
        match kind {
            Kind::Bool => Pattern::Bool(rng.chance(50)),
            Kind::Int => Pattern::Int(*rng.pick(&INTS)),
            Kind::Str => Pattern::Str(rng.pick(&STRS)),
            Kind::Void => Pattern::Wild,
            Kind::Tuple(items) => Pattern::Tuple(
                items
                    .iter()
                    .map(|item| Pattern::random(rng, item, names, depth + 1))
                    .collect(),
            ),
            _ => {
                let variants = variants(kind);
                let (name, fields) = rng.pick(&variants);
                Pattern::Variant(
                    name,
                    fields
                        .iter()
                        .map(|field| Pattern::random(rng, field, names, depth + 1))
                        .collect(),
                )
            }
        }
    }

    /// The pattern with one thing in it that is another: the other truth
    /// value, another number or string, another variant. Two arms that are
    /// the same but for that are what a shortcut may take for the same.
    fn changed(&self, rng: &mut Rng, kind: &Kind) -> Pattern {
        let one = |rng: &mut Rng, patterns: &[Pattern], kinds: &[Kind]| {
            let mut patterns = patterns.to_vec();
            if !patterns.is_empty() && patterns.len() == kinds.len() {
                let at = rng.below(patterns.len());
                patterns[at] = patterns[at].changed(rng, &kinds[at]);
            }
            patterns
        };
        match (self, kind) {
            (Pattern::Bool(b), _) => Pattern::Bool(!b),
            (Pattern::Int(i), _) => {
                let others: Vec<i64> = INTS.iter().copied().filter(|other| other != i).collect();
                Pattern::Int(*rng.pick(&others))
            }
            (Pattern::Str(s), _) => {
                let others: Vec<&'static str> =
                    STRS.iter().copied().filter(|other| other != s).collect();
                Pattern::Str(rng.pick(&others))
            }
            (Pattern::Tuple(items), Kind::Tuple(kinds)) => Pattern::Tuple(one(rng, items, kinds)),
            (Pattern::Variant(name, fields), _) => {
                let variants = variants(kind);
                let others: Vec<_> = variants.iter().filter(|(other, _)| other != name).collect();
                let kinds = (variants.iter())
                    .find(|(variant, _)| variant == name)
                    .map_or(Vec::new(), |(_, kinds)| kinds.clone());
                if fields.is_empty() || (!others.is_empty() && rng.chance(40)) {
                    match others.is_empty() {
                        true => self.clone(),
                        false => {
                            let (other, fields) = rng.pick(&others);
                            Pattern::Variant(other, vec![Pattern::Wild; fields.len()])
                        }
                    }
                } else {
                    Pattern::Variant(name, one(rng, fields, &kinds))
                }
            }
            (Pattern::Or(alternatives), _) => {
                let mut alternatives = alternatives.clone();
                let at = rng.below(alternatives.len());
                alternatives[at] = alternatives[at].changed(rng, kind);
                Pattern::Or(alternatives)
            }
            // Something in the place of anything.
            _ => {
                let mut names = None;
                (0..8)
                    .map(|_| Pattern::random(rng, kind, &mut names, 1))
                    .find(|p| !matches!(p, Pattern::Wild))
                    .unwrap_or(Pattern::Wild)
            }
        }
    }

    /// The pattern that a message names, such as `(_, B(true), None)`.
    pub fn parse(text: &str) -> Option<Pattern> {
        fn pattern(rest: &mut &str) -> Option<Pattern> {
            *rest = rest.trim_start();
            if let Some(after) = rest.strip_prefix('(') {
                *rest = after;
                return Some(Pattern::Tuple(list(rest)?));
            }
            if let Some(after) = rest.strip_prefix('"') {
                let (string, after) = after.split_once('"')?;
                *rest = after;
                let known = STRS.into_iter().chain([OTHER_STR]);
                return Some(Pattern::Str(known.into_iter().find(|s| *s == string)?));
            }
            let end = rest
                .find(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
                .unwrap_or(rest.len());
            let (word, after) = rest.split_at(end);
            *rest = after;
            if let Ok(number) = word.parse::<i64>() {
                return Some(Pattern::Int(number));
            }
            Some(match word {
                "_" => Pattern::Wild,
                "true" => Pattern::Bool(true),
                "false" => Pattern::Bool(false),
                _ => {
                    let name = ["A", "B", "C", "L", "M", "None", "Some"]
                        .into_iter()
                        .find(|name| *name == word)?;
                    let fields = match rest.strip_prefix('(') {
                        Some(after) => {
                            *rest = after;
                            list(rest)?
                        }
                        None => Vec::new(),
                    };
                    Pattern::Variant(name, fields)
                }
            })
        }
        // What follows a `(`, up to its `)`.
        fn list(rest: &mut &str) -> Option<Vec<Pattern>> {
            let mut items = Vec::new();
            loop {
                items.push(pattern(rest)?);
                *rest = rest.trim_start();
                if let Some(after) = rest.strip_prefix(')') {
                    *rest = after;
                    return Some(items);
                }
                *rest = rest.strip_prefix(',')?;
            }
        }
        let mut rest = text;
        let found = pattern(&mut rest)?;
        rest.trim().is_empty().then_some(found)
    }
}

/// The patterns that split a column by what can be in it: between them
/// they take every value, and each value once if they are tried in this
/// order. Only `_` for a column that is not split.
fn heads(kind: &Kind) -> Vec<Pattern> {
    match kind {
        Kind::Bool => vec![Pattern::Bool(true), Pattern::Bool(false)],
        // The last takes the numbers and strings that are left.
        Kind::Int => vec![Pattern::Int(INTS[0]), Pattern::Int(INTS[1]), Pattern::Wild],
        Kind::Str => vec![Pattern::Str(STRS[0]), Pattern::Wild],
        Kind::Tuple(_) | Kind::Void => vec![Pattern::Wild],
        kind => variants(kind)
            .into_iter()
            .map(|(name, fields)| Pattern::Variant(name, vec![Pattern::Wild; fields.len()]))
            .collect(),
    }
}

/// Arms for a tuple that take every value between them, and each value
/// once, tried in their order: one column after the other is split by what
/// can be in it, as far as `splits` goes. `cells` is the arm so far, and
/// `free` the columns that it says nothing about.
fn partition(
    rng: &mut Rng,
    items: &[Kind],
    cells: &mut Vec<Pattern>,
    free: &mut Vec<usize>,
    splits: &mut usize,
    out: &mut Vec<Vec<Pattern>>,
) {
    if free.is_empty() || *splits == 0 || rng.chance(15) {
        out.push(cells.clone());
        return;
    }
    *splits -= 1;
    let column = free.swap_remove(rng.below(free.len()));
    for pattern in heads(&items[column]) {
        cells[column] = pattern;
        partition(rng, items, cells, free, splits, out);
    }
    cells[column] = Pattern::Wild;
    free.push(column);
}

impl Match {
    /// Arms that cover a tuple exactly, and then one thing that is wrong
    /// with them, more often than not: where the arms are split the same
    /// way under `true` and under `false`, the checker goes into one of
    /// the two, and must not do so where they differ in one arm.
    fn split(rng: &mut Rng, kind: &Kind, items: &[Kind]) -> Vec<Arm> {
        let mut rows = Vec::new();
        let mut splits = rng.range(2, 12);
        let mut free: Vec<usize> = (0..items.len()).collect();
        let mut cells = vec![Pattern::Wild; items.len()];
        partition(rng, items, &mut cells, &mut free, &mut splits, &mut rows);
        let mut patterns: Vec<Pattern> = rows.into_iter().map(Pattern::Tuple).collect();
        let at = rng.below(patterns.len());
        match rng.below(10) {
            // A value is left over: an arm less, or one that takes less.
            0..=2 if patterns.len() > 1 => {
                patterns.remove(at);
            }
            3 | 4 => {
                if let Pattern::Tuple(cells) = &mut patterns[at] {
                    let column = rng.below(cells.len());
                    let mut names = None;
                    cells[column] = Pattern::random(rng, &items[column], &mut names, 1);
                }
            }
            // An arm that is not reached: one again, further down.
            5 | 6 => {
                let again = patterns[at].clone();
                let to = rng.range(at + 1, patterns.len());
                patterns.insert(to, again);
            }
            _ => {}
        }
        if rng.chance(30) {
            for i in (1..patterns.len()).rev() {
                patterns.swap(i, rng.below(i + 1));
            }
        }
        if rng.chance(15) {
            let mut names = Some(0);
            let to = rng.below(patterns.len() + 1);
            patterns.insert(to, Pattern::random(rng, kind, &mut names, 0));
        }
        patterns
            .into_iter()
            .map(|pattern| Arm {
                pattern,
                guarded: rng.chance(3),
            })
            .collect()
    }

    /// The same arms once under each constructor of one column, so that
    /// what is left of them under one is what is left under the next, as
    /// they are written: the checker then goes into one of the two. And
    /// most of the time something that makes this wrong, which is not in
    /// how the arms are written under either: one of them says another
    /// literal or variant in one place, or the type of the column is one
    /// whose constructors have fields of different types, of which one
    /// has no values. Then an arm that says nothing of the column, which
    /// is reached under one constructor and not under the other.
    fn twins(rng: &mut Rng, items: &[Kind], at: Option<usize>) -> Option<Vec<Arm>> {
        let columns: Vec<usize> = (0..items.len())
            .filter(|i| !matches!(items[*i], Kind::Int | Kind::Str) && heads(&items[*i]).len() > 1)
            .collect();
        if columns.is_empty() || items.len() < 2 {
            return None;
        }
        let at = at.unwrap_or_else(|| *rng.pick(&columns));
        let others: Vec<usize> = (0..items.len()).filter(|i| *i != at).collect();
        // Now and then all of it is as a wrong shortcut needs it: a row
        // that says a number or a string, another number or string in its
        // place under one constructor, and the arm that says nothing of
        // the column and the first of the two.
        let literal = (others.iter()).any(|c| matches!(items[*c], Kind::Int | Kind::Str));
        let pointed = literal && rng.chance(35);
        // What the arms say of the other columns: between them everything,
        // or whatever.
        let mut base: Vec<Vec<Pattern>> = Vec::new();
        if !pointed && rng.chance(40) {
            let mut splits = rng.range(1, 6);
            let mut cells = vec![Pattern::Wild; items.len()];
            let mut free = others.clone();
            partition(rng, items, &mut cells, &mut free, &mut splits, &mut base);
            if base.len() > 1 && rng.chance(30) {
                base.remove(rng.below(base.len()));
            }
        } else {
            for _ in 0..rng.range(1, if pointed { 2 } else { 4 }) {
                let mut names = None;
                let mut cells = vec![Pattern::Wild; items.len()];
                for column in &others {
                    cells[*column] = match &items[*column] {
                        Kind::Int if pointed || rng.chance(70) => Pattern::Int(*rng.pick(&INTS)),
                        Kind::Str if pointed || rng.chance(70) => Pattern::Str(rng.pick(&STRS)),
                        kind => Pattern::random(rng, kind, &mut names, 1),
                    };
                }
                base.push(cells);
            }
        }
        let heads = heads(&items[at]);
        // One of the rows with another thing in one place, and which row:
        // a place where the row says something rather than one where it
        // says nothing, and a number or a string rather than not.
        let other = |rng: &mut Rng, rows: &mut Vec<Vec<Pattern>>| {
            let mut said = Vec::new();
            let mut literals = Vec::new();
            for (row, cells) in rows.iter().enumerate() {
                for column in &others {
                    match cells[*column] {
                        Pattern::Wild | Pattern::Name(_) => {}
                        Pattern::Int(_) | Pattern::Str(_) => literals.push((row, *column)),
                        _ => said.push((row, *column)),
                    }
                }
            }
            let (row, column) = if !literals.is_empty() && (pointed || rng.chance(80)) {
                *rng.pick(&literals)
            } else if !said.is_empty() && rng.chance(85) {
                *rng.pick(&said)
            } else {
                (rng.below(rows.len()), *rng.pick(&others))
            };
            rows[row][column] = rows[row][column].changed(rng, &items[column]);
            row
        };
        // Under which constructor the arms are not the same: under one
        // that is not the first, or under none. Under none more often
        // where the types of the fields are what differs.
        let by_type = matches!(&items[at], Kind::H(x, y) if matches!((&**x, &**y), (Kind::Void, _) | (_, Kind::Void)));
        let changed = match rng.below(4) {
            0 if !pointed => None,
            1 | 2 if by_type && !pointed => None,
            _ => Some(rng.range(1, heads.len() - 1)),
        };
        let mut patterns = Vec::new();
        let mut row = None;
        for (i, head) in heads.iter().enumerate() {
            let mut rows = base.clone();
            if changed == Some(i) {
                row = Some(other(rng, &mut rows));
            }
            for mut cells in rows {
                cells[at] = head.clone();
                patterns.push(Pattern::Tuple(cells));
            }
        }
        // The arm that says nothing of the column: the row that is
        // another under one constructor, as it is under the others, most
        // of the time.
        if pointed || rng.chance(75) {
            let row = match row {
                Some(row) if pointed || rng.chance(85) => row,
                _ => rng.below(base.len()),
            };
            let mut rows = vec![base[row].clone()];
            if !pointed && rng.chance(15) {
                other(rng, &mut rows);
            }
            patterns.extend(rows.into_iter().map(Pattern::Tuple));
        }
        if rng.chance(20) {
            patterns.push(Pattern::Wild);
        }
        Some(
            patterns
                .into_iter()
                .map(|pattern| Arm {
                    pattern,
                    guarded: rng.chance(2),
                })
                .collect(),
        )
    }

    pub fn random(rng: &mut Rng) -> Match {
        if rng.chance(25) {
            let (items, at) = Kind::for_twins(rng);
            if let Some(arms) = Match::twins(rng, &items, Some(at)) {
                let kind = Kind::Tuple(items);
                return Match { kind, arms };
            }
        }
        let kind = Kind::random(rng);
        if let Kind::Tuple(items) = &kind {
            let way = rng.below(100);
            if way < 30 {
                let arms = Match::split(rng, &kind, items);
                return Match { kind, arms };
            }
            if way < 45
                && let Some(arms) = Match::twins(rng, items, None)
            {
                return Match { kind, arms };
            }
        }
        let mut arms = Vec::new();
        for _ in 0..rng.range(1, 12) {
            let mut names = Some(0);
            arms.push(Arm {
                pattern: Pattern::random(rng, &kind, &mut names, 0),
                guarded: rng.chance(8),
            });
        }
        // Arms that differ in one place, one after the other: what is
        // left of them under `true` is what is left under `false`, or is
        // it but for one arm.
        if let Kind::Tuple(items) = &kind
            && rng.chance(60)
        {
            for _ in 0..rng.range(1, 5) {
                let at = rng.below(items.len());
                let Kind::Bool = items[at] else {
                    continue;
                };
                let mut names = None;
                let Pattern::Tuple(mut cells) = Pattern::random(rng, &kind, &mut names, 1) else {
                    continue;
                };
                let to = rng.below(arms.len() + 1);
                for b in [false, true] {
                    cells[at] = Pattern::Bool(b);
                    let arm = Arm {
                        pattern: Pattern::Tuple(cells.clone()),
                        guarded: rng.chance(4),
                    };
                    arms.insert(to, arm);
                    // Now and then one of the two is another arm.
                    if rng.chance(15) {
                        let other = rng.below(cells.len());
                        cells[other] = Pattern::random(rng, &items[other], &mut names, 1);
                    }
                }
            }
        }
        if rng.chance(35) {
            arms.push(Arm {
                pattern: Pattern::Wild,
                guarded: false,
            });
        }
        Match { kind, arms }
    }

    /// The program, with the arm `i` on line `first_arm() + i`.
    pub fn text(&self) -> String {
        let mut text = format!(
            "{DECLARATIONS}fn f(t: {}) -> Int {{\n  match t {{\n",
            self.kind.text()
        );
        for (i, arm) in self.arms.iter().enumerate() {
            let guard = if arm.guarded { " if true" } else { "" };
            text += &format!("    {}{guard} => {i}\n", arm.pattern.text());
        }
        text + "  }\n}\n\nfn main() {}\n"
    }

    pub fn first_arm() -> usize {
        DECLARATIONS.lines().count() + 3
    }

    /// The arms that no value reaches, and the cases that no arm takes.
    /// An arm with a guard may be skipped, so it takes nothing from the
    /// arms after it.
    pub fn verdict(&self) -> (Vec<usize>, Vec<Value>) {
        let mut values = self.kind.values();
        let mut cases = self.kind.cases();
        let mut unreachable = Vec::new();
        for (i, arm) in self.arms.iter().enumerate() {
            if !values.iter().any(|v| arm.pattern.matches(v)) {
                unreachable.push(i);
            }
            if !arm.guarded {
                values.retain(|v| !arm.pattern.matches(v));
                cases.retain(|v| !arm.pattern.matches(v));
            }
        }
        (unreachable, cases)
    }
}
