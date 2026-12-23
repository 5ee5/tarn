//! Exhaustiveness and reachability of patterns (SPEC 7.5 and 8).
//!
//! The method is the usual one: a `match` is a matrix with one row of
//! patterns per arm. The matrix is split by the constructors that appear
//! in its first column until a row of nothing is reached.
//!
//! The question is NP-hard, and the method takes time that doubles with
//! every column that is split, in the worst case. What is certain is used
//! to stop early: a row of nothing but `_` and names matches every value
//! there is, so with such a row nothing is missing and no other row is of
//! use, whatever the other rows are. A `match` that ends in `_` is
//! answered at once by that, and one that is split is answered in every
//! part where an arm has become such a row. And a column is not gone into
//! twice for the same thing: where two constructors leave the same rows,
//! as `true` and `false` do under arms that only differ in that column,
//! what was found for the one that nothing is missing, or that a pattern
//! is of no use, holds for the other.

use std::rc::Rc;

use super::infer::Infer;
use super::large::is_leaf;
use crate::hir::{AdtKind, Pat, Program};
use crate::types::{AdtId, Ty};

#[derive(Clone, PartialEq)]
enum Ctor {
    Bool(bool),
    Variant(AdtId, u32),
    Tuple(usize),
    Int(i64),
    Str(Rc<[u8]>),
}

pub struct Space<'a> {
    pub program: &'a Program,
    pub infer: &'a Infer,
}

type Row = Vec<Pat>;

/// Whether a row matches every value: it has `_` or a name in each column.
fn matches_all(row: &Row) -> bool {
    row.iter().all(|p| matches!(p, Pat::Wild | Pat::Bind(_)))
}

/// Whether two patterns match the same values because they are written
/// the same, but for the names in them.
fn same(a: &Pat, b: &Pat) -> bool {
    match (a, b) {
        (Pat::Wild | Pat::Bind(_), Pat::Wild | Pat::Bind(_)) => true,
        (Pat::Int(a), Pat::Int(b)) => a == b,
        (Pat::Str(a), Pat::Str(b)) => a == b,
        (Pat::Bool(a), Pat::Bool(b)) => a == b,
        (
            Pat::Variant {
                adt: a,
                variant: v,
                args: xs,
            },
            Pat::Variant {
                adt: b,
                variant: w,
                args: ys,
            },
        ) => a == b && v == w && same_row(xs, ys),
        (Pat::Tuple(xs), Pat::Tuple(ys)) | (Pat::Or(xs), Pat::Or(ys)) => same_row(xs, ys),
        _ => false,
    }
}

fn same_row(a: &[Pat], b: &[Pat]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
}

/// What is left of a question after a constructor was taken for the first
/// column: the rows, the pattern that is asked about if there is one, and
/// the types of the columns.
struct Rest {
    rows: Vec<Row>,
    pattern: Row,
    tys: Vec<Ty>,
}

impl Rest {
    fn is(&self, rows: &[Row], pattern: &[Pat], tys: &[Ty]) -> bool {
        self.rows.len() == rows.len()
            && same_row(&self.pattern, pattern)
            && (self.rows.iter().zip(rows)).all(|(a, b)| same_row(a, b))
            && self.tys == tys
    }
}

impl Space<'_> {
    /// A value that no row matches, written as a pattern; `None` if the
    /// rows cover everything.
    pub fn missing(&self, rows: &[Pat], ty: &Ty) -> Option<String> {
        let rows: Vec<Row> = rows.iter().map(|p| vec![p.clone()]).collect();
        self.find_missing(&rows, std::slice::from_ref(ty))
            .map(|w| w.join(", "))
    }

    /// True if `pat` matches some value that none of `rows` matches.
    pub fn useful(&self, rows: &[Pat], pat: &Pat, ty: &Ty) -> bool {
        let rows: Vec<Row> = rows.iter().map(|p| vec![p.clone()]).collect();
        self.is_useful(&rows, std::slice::from_ref(pat), std::slice::from_ref(ty))
    }

    fn head(&self, p: &Pat) -> Option<Ctor> {
        Some(match p {
            Pat::Wild | Pat::Bind(_) | Pat::Or(_) => return None,
            Pat::Int(v) => Ctor::Int(*v),
            Pat::Str(s) => Ctor::Str(s.clone()),
            Pat::Bool(b) => Ctor::Bool(*b),
            Pat::Variant { adt, variant, .. } => Ctor::Variant(*adt, *variant),
            Pat::Tuple(items) => Ctor::Tuple(items.len()),
        })
    }

    /// Rows with `|` in the first column, written out one per alternative.
    fn expand(&self, rows: &[Row]) -> Vec<Row> {
        let mut out = Vec::new();
        for row in rows {
            self.expand_row(row, &mut out);
        }
        out
    }

    fn expand_row(&self, row: &Row, out: &mut Vec<Row>) {
        match row.first() {
            Some(Pat::Or(alts)) => {
                for alt in alts {
                    let mut r = vec![alt.clone()];
                    r.extend_from_slice(&row[1..]);
                    self.expand_row(&r, out);
                }
            }
            _ => out.push(row.clone()),
        }
    }

    /// The types of the fields of a constructor of type `ty`.
    fn field_types(&self, ctor: &Ctor, ty: &Ty) -> Vec<Ty> {
        match (ctor, self.infer.shallow(ty)) {
            (Ctor::Variant(adt, v), Ty::Adt(_, _, args)) => {
                let sizes = self.infer.sizes(&args);
                self.program.adts[adt.0 as usize].variants()[*v as usize]
                    .fields
                    .iter()
                    .map(|f| {
                        // A field can have a larger type than the type it
                        // is a field of, and that one a larger type again.
                        // Where a type is too large (SPEC 16) the pattern
                        // has its error, and nothing is worked out from
                        // the type, which is not even made.
                        if Infer::is_wide(f, &sizes) {
                            return Ty::Error;
                        }
                        let t = f.subst(&args);
                        if !is_leaf(&t) && self.infer.is_too_large(&t) {
                            Ty::Error
                        } else {
                            t
                        }
                    })
                    .collect()
            }
            (Ctor::Variant(adt, v), _) => vec![
                Ty::Error;
                self.program.adts[adt.0 as usize].variants()
                    [*v as usize]
                    .fields
                    .len()
            ],
            (Ctor::Tuple(_), Ty::Tuple(items)) => items,
            (Ctor::Tuple(n), _) => vec![Ty::Error; *n],
            _ => Vec::new(),
        }
    }

    /// Every constructor of a type, if they can be listed.
    fn all_ctors(&self, ty: &Ty, used: &[Ctor]) -> Option<Vec<Ctor>> {
        match self.infer.shallow(ty) {
            Ty::Bool => Some(vec![Ctor::Bool(true), Ctor::Bool(false)]),
            Ty::Tuple(items) => Some(vec![Ctor::Tuple(items.len())]),
            Ty::Adt(id, _, _) => match &self.program.adts[id.0 as usize].kind {
                AdtKind::Enum(variants) => Some(
                    (0..variants.len())
                        .map(|v| Ctor::Variant(id, v as u32))
                        .collect(),
                ),
                AdtKind::Struct(_) => None,
            },
            // The type is not known (an error was reported). The patterns
            // say what it would be.
            Ty::Error | Ty::Var(_) => match used.first() {
                Some(Ctor::Variant(id, _)) => {
                    let n = self.program.adts[id.0 as usize].variants().len();
                    Some((0..n).map(|v| Ctor::Variant(*id, v as u32)).collect())
                }
                Some(Ctor::Tuple(n)) => Some(vec![Ctor::Tuple(*n)]),
                Some(Ctor::Bool(_)) => Some(vec![Ctor::Bool(true), Ctor::Bool(false)]),
                _ => None,
            },
            _ => None,
        }
    }

    fn arity(&self, ctor: &Ctor) -> usize {
        match ctor {
            Ctor::Variant(adt, v) => self.program.adts[adt.0 as usize].variants()[*v as usize]
                .fields
                .len(),
            Ctor::Tuple(n) => *n,
            _ => 0,
        }
    }

    /// The rows that can match a value built with `ctor`, with the first
    /// column replaced by the fields.
    fn specialize(&self, rows: &[Row], ctor: &Ctor) -> Vec<Row> {
        let n = self.arity(ctor);
        let mut out = Vec::new();
        for row in rows {
            if let Some(r) = self.specialize_row(row, ctor, n) {
                out.push(r);
            }
        }
        out
    }

    fn specialize_row(&self, row: &Row, ctor: &Ctor, n: usize) -> Option<Row> {
        let mut r: Row = match &row[0] {
            Pat::Wild | Pat::Bind(_) => vec![Pat::Wild; n],
            Pat::Variant { args, .. } if self.head(&row[0]).as_ref() == Some(ctor) => args.clone(),
            Pat::Tuple(items) if self.head(&row[0]).as_ref() == Some(ctor) => items.clone(),
            p if self.head(p).as_ref() == Some(ctor) => Vec::new(),
            _ => return None,
        };
        // An earlier error may have left the wrong number of sub-patterns.
        r.resize(n, Pat::Wild);
        r.extend_from_slice(&row[1..]);
        Some(r)
    }

    fn default_rows(&self, rows: &[Row]) -> Vec<Row> {
        rows.iter()
            .filter(|r| matches!(r[0], Pat::Wild | Pat::Bind(_)))
            .map(|r| r[1..].to_vec())
            .collect()
    }

    fn used_ctors(&self, rows: &[Row]) -> Vec<Ctor> {
        let mut used: Vec<Ctor> = Vec::new();
        for row in rows {
            if let Some(c) = self.head(&row[0])
                && !used.contains(&c)
            {
                used.push(c);
            }
        }
        used
    }

    fn show(&self, ctor: &Ctor, fields: &[String]) -> String {
        match ctor {
            Ctor::Bool(b) => b.to_string(),
            Ctor::Int(v) => v.to_string(),
            Ctor::Str(s) => format!("{:?}", String::from_utf8_lossy(s)),
            Ctor::Tuple(_) => format!("({})", fields.join(", ")),
            Ctor::Variant(adt, v) => {
                let name = &self.program.adts[adt.0 as usize].variants()[*v as usize].name;
                if fields.is_empty() {
                    name.clone()
                } else {
                    format!("{name}({})", fields.join(", "))
                }
            }
        }
    }

    fn find_missing(&self, rows: &[Row], tys: &[Ty]) -> Option<Vec<String>> {
        if rows.iter().any(matches_all) {
            return None;
        }
        if tys.is_empty() {
            return if rows.is_empty() {
                Some(Vec::new())
            } else {
                None
            };
        }
        let rows = self.expand(rows);
        let used = self.used_ctors(&rows);
        let all = self.all_ctors(&tys[0], &used);
        let complete = all
            .as_ref()
            .is_some_and(|all| all.iter().all(|c| used.contains(c)));
        if complete {
            // What was left under the constructor before, where nothing
            // was missing.
            let mut covered: Option<Rest> = None;
            for ctor in all.iter().flatten() {
                let mut sub_tys = self.field_types(ctor, &tys[0]);
                let n = self.arity(ctor);
                sub_tys.resize(n, Ty::Error);
                sub_tys.extend_from_slice(&tys[1..]);
                let sub_rows = self.specialize(&rows, ctor);
                if (covered.as_ref()).is_some_and(|rest| rest.is(&sub_rows, &[], &sub_tys)) {
                    continue;
                }
                if let Some(w) = self.find_missing(&sub_rows, &sub_tys) {
                    let mut out = vec![self.show(ctor, &w[..n])];
                    out.extend_from_slice(&w[n..]);
                    return Some(out);
                }
                covered = Some(Rest {
                    rows: sub_rows,
                    pattern: Vec::new(),
                    tys: sub_tys,
                });
            }
            return None;
        }
        let w = self.find_missing(&self.default_rows(&rows), &tys[1..])?;
        let first = match all.iter().flatten().find(|c| !used.contains(c)) {
            Some(ctor) => self.show(ctor, &vec!["_".to_string(); self.arity(ctor)]),
            None => "_".to_string(),
        };
        let mut out = vec![first];
        out.extend(w);
        Some(out)
    }

    fn is_useful(&self, rows: &[Row], v: &[Pat], tys: &[Ty]) -> bool {
        if rows.iter().any(matches_all) {
            return false;
        }
        if v.is_empty() {
            return rows.is_empty();
        }
        let rows = self.expand(rows);
        if let Pat::Or(alts) = &v[0] {
            return alts.iter().any(|alt| {
                let mut r = vec![alt.clone()];
                r.extend_from_slice(&v[1..]);
                self.is_useful(&rows, &r, tys)
            });
        }
        // What was left under the constructor before, where the pattern
        // was of no use.
        let mut useless: Option<Rest> = None;
        let mut with = |ctor: &Ctor| {
            let n = self.arity(ctor);
            let mut sub_tys = self.field_types(ctor, &tys[0]);
            sub_tys.resize(n, Ty::Error);
            sub_tys.extend_from_slice(&tys[1..]);
            let Some(r) = self.specialize_row(&v.to_vec(), ctor, n) else {
                return false;
            };
            let sub_rows = self.specialize(&rows, ctor);
            if (useless.as_ref()).is_some_and(|rest| rest.is(&sub_rows, &r, &sub_tys)) {
                return false;
            }
            let useful = self.is_useful(&sub_rows, &r, &sub_tys);
            if !useful {
                useless = Some(Rest {
                    rows: sub_rows,
                    pattern: r,
                    tys: sub_tys,
                });
            }
            useful
        };
        if let Some(ctor) = self.head(&v[0]) {
            return with(&ctor);
        }
        let used = self.used_ctors(&rows);
        match self.all_ctors(&tys[0], &used) {
            // An enum without variants has no value, so no arm for one is
            // ever taken; but `find_missing` asks for `Err(_)` of a
            // `Result[T, Void]`, and the arm that is asked for cannot be
            // the arm that is refused. Such a pattern counts as reachable.
            Some(all) if !all.is_empty() && all.iter().all(|c| used.contains(c)) => {
                all.iter().any(&mut with)
            }
            _ => self.is_useful(&self.default_rows(&rows), &v[1..], &tys[1..]),
        }
    }
}
