//! Random `match` expressions over types with few values, and what is true
//! of them, found by trying every value (SPEC 7.5 and 8).
//!
//! The checker answers two questions about a `match` without trying
//! anything: whether an arm can be reached, and whether a value is left
//! over. Its method takes shortcuts, and a shortcut that is wrong gives a
//! wrong answer for some arrangement of arms and no crash. So here the
//! arms are random, and the answers are worked out again the slow way.

use super::Rng;

/// A type whose values can all be listed.
#[derive(Clone)]
pub enum Kind {
    Bool,
    /// `enum E { A, B(Bool), C(Bool, Bool) }`.
    E,
    Option(Box<Kind>),
    Tuple(Vec<Kind>),
}

#[derive(Clone, PartialEq, Debug)]
pub enum Value {
    Bool(bool),
    /// A variant of `E` or of `Option`, by its name.
    Variant(&'static str, Vec<Value>),
    Tuple(Vec<Value>),
}

#[derive(Clone, Debug)]
pub enum Pattern {
    Wild,
    Name(usize),
    Bool(bool),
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

pub const DECLARATIONS: &str = "enum E {\n  A\n  B(Bool)\n  C(Bool, Bool)\n}\n\n";

/// The variants of `E` and of `Option`, with the types of their fields.
fn variants(kind: &Kind) -> Vec<(&'static str, Vec<Kind>)> {
    match kind {
        Kind::E => vec![
            ("A", Vec::new()),
            ("B", vec![Kind::Bool]),
            ("C", vec![Kind::Bool, Kind::Bool]),
        ],
        Kind::Option(inner) => vec![("None", Vec::new()), ("Some", vec![(**inner).clone()])],
        _ => Vec::new(),
    }
}

impl Kind {
    pub fn text(&self) -> String {
        match self {
            Kind::Bool => "Bool".to_string(),
            Kind::E => "E".to_string(),
            Kind::Option(inner) => format!("Option[{}]", inner.text()),
            Kind::Tuple(items) => {
                let items: Vec<String> = items.iter().map(Kind::text).collect();
                format!("({})", items.join(", "))
            }
        }
    }

    /// Every list of values of the types `kinds`.
    fn all(kinds: &[Kind]) -> Vec<Vec<Value>> {
        let mut lists = vec![Vec::new()];
        for kind in kinds {
            let values = kind.values();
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

    /// Every value of the type.
    pub fn values(&self) -> Vec<Value> {
        match self {
            Kind::Bool => vec![Value::Bool(true), Value::Bool(false)],
            Kind::Tuple(items) => Kind::all(items).into_iter().map(Value::Tuple).collect(),
            _ => variants(self)
                .into_iter()
                .flat_map(|(name, fields)| {
                    let lists = Kind::all(&fields);
                    lists
                        .into_iter()
                        .map(move |list| Value::Variant(name, list))
                })
                .collect(),
        }
    }

    /// A random type with at most a few thousand values.
    pub fn random(rng: &mut Rng) -> Kind {
        fn small(rng: &mut Rng) -> Kind {
            match rng.below(8) {
                0..=3 => Kind::Bool,
                4 | 5 => Kind::E,
                6 => Kind::Option(Box::new(Kind::Bool)),
                _ => Kind::Option(Box::new(Kind::E)),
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
                    let item = match rng.below(6) {
                        0 => Kind::Tuple(vec![small(rng), small(rng)]),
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
            Pattern::Variant(name, fields) if fields.is_empty() => name.to_string(),
            Pattern::Variant(name, fields) => format!("{name}({})", list(fields, ", ")),
            Pattern::Tuple(items) => format!("({})", list(items, ", ")),
            Pattern::Or(alternatives) => list(alternatives, " | "),
        }
    }

    pub fn matches(&self, value: &Value) -> bool {
        let all = |ps: &[Pattern], vs: &[Value]| {
            ps.len() == vs.len() && ps.iter().zip(vs).all(|(p, v)| p.matches(v))
        };
        match (self, value) {
            (Pattern::Wild | Pattern::Name(_), _) => true,
            (Pattern::Bool(a), Value::Bool(b)) => a == b,
            (Pattern::Variant(a, ps), Value::Variant(b, vs)) => a == b && all(ps, vs),
            (Pattern::Tuple(ps), Value::Tuple(vs)) => all(ps, vs),
            (Pattern::Or(alternatives), _) => alternatives.iter().any(|p| p.matches(value)),
            _ => false,
        }
    }

    /// A random pattern for a type. `names` counts the names given so far,
    /// and is `None` where a name may not be bound: in an alternative.
    fn random(rng: &mut Rng, kind: &Kind, names: &mut Option<usize>, depth: usize) -> Pattern {
        let wild = match kind {
            Kind::Tuple(_) if depth == 0 => 10,
            Kind::Bool => 55,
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

    /// The pattern that a message names, such as `(_, B(true), None)`.
    pub fn parse(text: &str) -> Option<Pattern> {
        fn pattern(rest: &mut &str) -> Option<Pattern> {
            *rest = rest.trim_start();
            if let Some(after) = rest.strip_prefix('(') {
                *rest = after;
                return Some(Pattern::Tuple(list(rest)?));
            }
            let end = rest
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(rest.len());
            let (word, after) = rest.split_at(end);
            *rest = after;
            Some(match word {
                "_" => Pattern::Wild,
                "true" => Pattern::Bool(true),
                "false" => Pattern::Bool(false),
                _ => {
                    let name = ["A", "B", "C", "None", "Some"]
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

/// Arms for a tuple that take every value between them, and each value
/// once: one column after the other is split by what can be in it, as far
/// as `splits` goes. `cells` is the arm so far, and `free` the columns
/// that it says nothing about.
fn partition(
    rng: &mut Rng,
    items: &[Kind],
    cells: &mut Vec<Pattern>,
    free: &mut Vec<usize>,
    splits: &mut usize,
    out: &mut Vec<Pattern>,
) {
    if free.is_empty() || *splits == 0 || rng.chance(15) {
        out.push(Pattern::Tuple(cells.clone()));
        return;
    }
    *splits -= 1;
    let column = free.swap_remove(rng.below(free.len()));
    let inside: Vec<Pattern> = match &items[column] {
        Kind::Bool => vec![Pattern::Bool(true), Pattern::Bool(false)],
        // Not split: the column stays as it is.
        Kind::Tuple(_) => vec![Pattern::Wild],
        kind => variants(kind)
            .into_iter()
            .map(|(name, fields)| Pattern::Variant(name, vec![Pattern::Wild; fields.len()]))
            .collect(),
    };
    for pattern in inside {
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
        let mut patterns = Vec::new();
        let mut splits = rng.range(2, 12);
        let mut free: Vec<usize> = (0..items.len()).collect();
        let mut cells = vec![Pattern::Wild; items.len()];
        partition(
            rng,
            items,
            &mut cells,
            &mut free,
            &mut splits,
            &mut patterns,
        );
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

    pub fn random(rng: &mut Rng) -> Match {
        let kind = Kind::random(rng);
        if let Kind::Tuple(items) = &kind
            && rng.chance(45)
        {
            let arms = Match::split(rng, &kind, items);
            return Match { kind, arms };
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

    /// The arms that no value reaches, and the values that no arm takes.
    /// An arm with a guard may be skipped, so it takes nothing from the
    /// arms after it.
    pub fn verdict(&self) -> (Vec<usize>, Vec<Value>) {
        let mut left = self.kind.values();
        let mut unreachable = Vec::new();
        for (i, arm) in self.arms.iter().enumerate() {
            if !left.iter().any(|v| arm.pattern.matches(v)) {
                unreachable.push(i);
            }
            if !arm.guarded {
                left.retain(|v| !arm.pattern.matches(v));
            }
        }
        (unreachable, left)
    }
}
