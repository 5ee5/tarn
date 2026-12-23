//! The native backend: x86-64 machine code through Cranelift.
//!
//! The checked tree is generic; machine code is not. A function is compiled
//! once for every list of type arguments it is used with (an *instance*),
//! starting from `main` and following calls. Inside an instance every type
//! is known, which settles three things at compile time: which values are
//! references that must be counted, how `==`, `<` and text work for a value,
//! and what an object holds when it is freed. The last two are not compiled
//! into code but into *descriptors*: small tables in the program's data that
//! the runtime library reads.
//!
//! A value is one 64-bit word, a number or the address of an object (see
//! `runtime/src/lib.rs` for the layout of objects), or up to four words for
//! a small tuple or enum that is laid *flat*: its parts, or the index of the
//! variant and then that variant's fields, lie wherever the value is, in
//! registers, in a field, in an element of a list (`docs/VALUES.md`). So a
//! function has as many integer arguments as its parameters have words, and
//! as many integer results as its result has.

mod func;
mod quiet;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use cranelift_codegen::binemit::Reloc;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::{self, AbiParam, InstBuilder, types};
use cranelift_codegen::isa::CallConv;
use cranelift_codegen::settings::{self, Configurable};
use cranelift_module::{
    DataDescription, DataId, FuncId, Linkage, Module, ModuleReloc, default_libcall_names,
};
use cranelift_object::{ObjectBuilder, ObjectModule};

use crate::hir::{AdtKind, FnId, Program};
use crate::source::{FileId, SourceMap, Span};
use crate::types::Ty;

/// The runtime library, built by `build.rs`.
static RUNTIME: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/libtarn_rt.a"));
static RUNTIME_AETHEROS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/libtarn_rt_aetheros.a"));

/// The count that objects in the program's data start with.
const IMMORTAL: i64 = 1 << 62;

// Kinds of descriptors; the same numbers as in `runtime/src/obj.rs`.
const INT: u64 = 0;
const FLOAT: u64 = 1;
const BOOL: u64 = 2;
const UNIT: u64 = 3;
const STR: u64 = 4;
const LIST: u64 = 5;
const TUPLE: u64 = 6;
const STRUCT: u64 = 7;
const ENUM: u64 = 8;
const FN: u64 = 9;
const NEVER: u64 = 10;
const CLOSURE: u64 = 11;

/// What to compile.
#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    /// A program: `main` and everything it reaches.
    Program,
    /// The tests of the root file, runnable one at a time.
    Tests,
}

/// The system a program is built for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Linux,
    AetherOs {
        /// The AetherOS source tree: its C library is compiled from there.
        sources: PathBuf,
        /// The memory the program brings with it, for heap and stack.
        memory: usize,
    },
}

/// What a program for AetherOS gets when nothing else is asked for, and the
/// least and most that can be asked for, in MiB.
pub const AETHEROS_MEMORY: usize = 64;
pub const AETHEROS_MEMORY_RANGE: std::ops::RangeInclusive<usize> = 8..=1024;
/// The largest program file the system loads.
const AETHEROS_LARGEST_IMAGE: u64 = 4 << 20;

/// One function for one list of type arguments.
type Instance = (FnId, Vec<Ty>);

/// The largest frame a function may have without a check of its own, in
/// bytes: a quarter of what the runtime keeps free below the stack limit
/// (`MARGIN` in `runtime/src/start.rs`).
///
/// The rule that keeps a program inside its stack. Before a call, compiled
/// code compares its stack pointer with the limit (`check_stack`), so the
/// frame that makes a call lies above the limit. The function that is
/// called takes its frame below that without asking, and so does the
/// function inside a function value, which calls the function it stands
/// for (`compile_wrapper`); then come the functions of the runtime, which
/// do not check either. Two frames of this size are half of the margin, and
/// the runtime has the other half (it needs less than a tenth of that: its
/// largest frames are the 8 KiB buffers of `tarn_fs_read` and
/// `tarn_proc_run`, and what recurses there checks for itself).
///
/// A function with a larger frame is *deep*: it is entered through a few
/// instructions that compare where its frame will end with the limit
/// before anything of the frame is written (`Gen::enter_checked`).
const LARGEST_FRAME: u32 = 64 << 10;

/// A compiled function that is not yet in the object file.
struct Unit {
    id: FuncId,
    /// The instance it is, if it can be compiled again.
    again: Option<Instance>,
    align: u64,
    code: Vec<u8>,
    relocs: Vec<ModuleReloc>,
    /// How far below the address it is entered with its frame ends.
    frame: u32,
    /// `Cx::unnoted`.
    unnoted: Vec<FuncId>,
}

/// The largest frames of a program's functions, for the tests of the stack
/// check.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Frames {
    /// The largest frame of any function, in bytes.
    pub largest: u32,
    /// How many functions check the stack where they are entered.
    pub deep: usize,
}

/// The most words a value can be; `MAX_WORDS` of the runtime.
const MAX_WORDS: usize = 4;

/// How a value of a type lies in its words.
enum Shape {
    /// One word.
    One,
    /// The fields, one after the other.
    Tuple(Vec<Ty>),
    /// The index of the variant, then the fields of that variant; the
    /// words it does not use are 0.
    Enum(Vec<Vec<Ty>>),
}

/// What one word of a value can be.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    /// A number.
    Plain,
    /// A counted reference, or a number below `FIRST_POINTER`: a variant
    /// without fields, or the 0 of a word that the variant at hand does
    /// not use.
    Pointer,
    /// A number in one variant and a reference in another.
    Mixed,
}

struct Layout {
    shape: Shape,
    words: usize,
    /// True if a value holds references that are counted.
    refs: bool,
    /// For each word, over all variants. Where no word is `Mixed`, the
    /// references of a value can be counted without looking at which
    /// variant it is.
    classes: Vec<Class>,
}

/// The enums that are laid flat if they are small: those with a variant
/// that has fields, which do not contain themselves. "Contain" follows the
/// fields through tuples and the type arguments of enums; lists, structs
/// and functions are addresses. `Option` and `Result` are two of them.
/// This is a property of the declaration, so that all instances of an enum
/// are represented in the same way; whether one is small enough depends
/// on its type arguments (`Gen::layout`).
fn flat_adts(program: &Program) -> Vec<bool> {
    fn inline(ty: &Ty, program: &Program, out: &mut Vec<usize>) {
        match ty {
            Ty::Tuple(items) => items.iter().for_each(|t| inline(t, program, out)),
            Ty::Adt(id, _, args)
                if matches!(program.adts[id.0 as usize].kind, AdtKind::Enum(_)) =>
            {
                out.push(id.0 as usize);
                args.iter().for_each(|t| inline(t, program, out));
            }
            _ => {}
        }
    }
    let edges: Vec<Vec<usize>> = program
        .adts
        .iter()
        .map(|adt| {
            let mut out = Vec::new();
            for v in adt.variants() {
                v.fields.iter().for_each(|t| inline(t, program, &mut out));
            }
            out
        })
        .collect();
    let contains_itself = |start: usize| {
        let mut seen = vec![false; edges.len()];
        let mut work = edges[start].clone();
        while let Some(at) = work.pop() {
            if at == start {
                return true;
            }
            if !std::mem::replace(&mut seen[at], true) {
                work.extend(&edges[at]);
            }
        }
        false
    };
    program
        .adts
        .iter()
        .enumerate()
        .map(|(i, adt)| adt.variants().iter().any(|v| !v.fields.is_empty()) && !contains_itself(i))
        .collect()
}

/// True if values of this type are references that are counted.
fn counted(ty: &Ty) -> bool {
    !matches!(
        ty,
        Ty::Int
            | Ty::Float
            | Ty::Bool
            | Ty::Unit
            | Ty::Never
            | Ty::Param(..)
            | Ty::Var(_)
            | Ty::Error
    )
}

struct Gen<'p> {
    program: &'p Program,
    map: &'p SourceMap,
    module: ObjectModule,
    /// The compiled form of each instance asked for so far.
    instances: HashMap<Instance, FuncId>,
    /// Instances asked for and not yet compiled.
    queue: Vec<(Instance, FuncId)>,
    /// For a function used as a value: the object that is the value, and
    /// the function in it, which takes the object as an extra argument.
    fn_values: HashMap<Instance, DataId>,
    wrappers: Vec<(Instance, FuncId)>,
    /// What has been compiled since the last `drain`, in that order.
    units: Vec<Unit>,
    /// The functions with a frame larger than `LARGEST_FRAME`. Whoever
    /// calls one by name notes the position of the call first.
    deep: HashSet<FuncId>,
    frames: Frames,
    descs: HashMap<Ty, DataId>,
    /// For each struct or enum: whether it is an enum that is laid flat.
    flat_adts: Vec<bool>,
    /// For each function: whether calling it leaves every object holding
    /// what it holds (`quiet.rs`).
    quiet: Rc<[bool]>,
    layouts: HashMap<Ty, Rc<Layout>>,
    one_plain: Rc<Layout>,
    one_pointer: Rc<Layout>,
    closure_layouts: HashMap<Vec<Ty>, DataId>,
    strings: HashMap<Vec<u8>, DataId>,
    runtime: HashMap<&'static str, FuncId>,
    globals: HashMap<&'static str, DataId>,
    /// The files that positions refer to, in the order of their numbers.
    files: Vec<FileId>,
    errors: Vec<String>,
}

/// Compiles a checked program to an object file.
pub fn compile(
    program: &Program,
    map: &SourceMap,
    root: FileId,
    mode: Mode,
    target: &Target,
) -> Result<Vec<u8>, String> {
    compile_and_measure(program, map, root, mode, target).map(|(object, _)| object)
}

/// `compile`, and what it found out about the frames.
pub fn compile_and_measure(
    program: &Program,
    map: &SourceMap,
    root: FileId,
    mode: Mode,
    target: &Target,
) -> Result<(Vec<u8>, Frames), String> {
    let mut flags = settings::builder();
    let set = |flags: &mut settings::Builder, name: &str, value: &str| {
        flags
            .set(name, value)
            .map_err(|e| format!("cranelift setting {name}: {e}"))
    };
    set(&mut flags, "opt_level", "speed")?;
    set(&mut flags, "is_pic", "false")?;
    set(&mut flags, "enable_probestack", "false")?;
    set(&mut flags, "unwind_info", "false")?;
    // A result of three or four words comes back through an address that
    // Cranelift passes by itself.
    set(&mut flags, "enable_multi_ret_implicit_sret", "true")?;
    set(
        &mut flags,
        "enable_verifier",
        if cfg!(debug_assertions) {
            "true"
        } else {
            "false"
        },
    )?;
    let isa = cranelift_codegen::isa::lookup_by_name("x86_64-unknown-linux-gnu")
        .map_err(|e| format!("cranelift target: {e}"))?
        .finish(settings::Flags::new(flags))
        .map_err(|e| format!("cranelift target: {e}"))?;
    let builder =
        ObjectBuilder::new(isa, "tarn", default_libcall_names()).map_err(|e| e.to_string())?;
    let mut g = Gen {
        program,
        map,
        module: ObjectModule::new(builder),
        instances: HashMap::new(),
        queue: Vec::new(),
        fn_values: HashMap::new(),
        wrappers: Vec::new(),
        units: Vec::new(),
        deep: HashSet::new(),
        frames: Frames::default(),
        descs: HashMap::new(),
        flat_adts: flat_adts(program),
        quiet: quiet::functions(program).into(),
        layouts: HashMap::new(),
        one_plain: Rc::new(Layout {
            shape: Shape::One,
            words: 1,
            refs: false,
            classes: vec![Class::Plain],
        }),
        one_pointer: Rc::new(Layout {
            shape: Shape::One,
            words: 1,
            refs: true,
            classes: vec![Class::Pointer],
        }),
        closure_layouts: HashMap::new(),
        strings: HashMap::new(),
        runtime: HashMap::new(),
        globals: HashMap::new(),
        files: Vec::new(),
        errors: Vec::new(),
    };

    // The roots: `main`, or the tests.
    let entry = match mode {
        Mode::Program => program.entry.map(|f| g.instance(f, Vec::new())),
        Mode::Tests => None,
    };
    let tests: Vec<FuncId> = match mode {
        Mode::Program => Vec::new(),
        Mode::Tests => {
            let own: Vec<FnId> = program
                .tests
                .iter()
                .filter(|t| t.span.file == root)
                .map(|t| t.func)
                .collect();
            own.into_iter().map(|f| g.instance(f, Vec::new())).collect()
        }
    };
    g.drain();
    g.emit_main(entry)?;
    g.emit_tables(&tests)?;
    if let Target::AetherOs { memory, .. } = target {
        g.emit_arena(*memory)?;
    }
    g.drain();
    if let Some(first) = g.errors.first() {
        return Err(first.clone());
    }
    let frames = g.frames;
    let object = g
        .module
        .finish()
        .emit()
        .map_err(|e| format!("writing the object file: {e}"))?;
    Ok((object, frames))
}

impl<'p> Gen<'p> {
    /// A signature of `params` words in and `results` words out.
    fn signature_of(&self, params: usize, results: usize) -> ir::Signature {
        let mut sig = ir::Signature::new(CallConv::SystemV);
        sig.params.resize(params, AbiParam::new(types::I64));
        sig.returns.resize(results, AbiParam::new(types::I64));
        sig
    }

    /// A signature of `params` words in and one word out: every function
    /// of the runtime, and everything the runtime calls.
    fn signature(&self, params: usize) -> ir::Signature {
        self.signature_of(params, 1)
    }

    /// The signature of a function with these parameters and this result.
    /// `closure`: the object of a function value comes first.
    fn signature_for(&mut self, params: &[Ty], ret: &Ty, closure: bool) -> ir::Signature {
        let words: usize = params.iter().map(|t| self.size(t)).sum();
        let results = self.size(ret);
        self.signature_of(words + usize::from(closure), results)
    }

    /// The signature of an instance.
    fn signature_of_instance(&mut self, func: FnId, targs: &[Ty], closure: bool) -> ir::Signature {
        let f = &self.program.fns[func.0 as usize];
        let params: Vec<Ty> = f.param_types.iter().map(|t| t.subst(targs)).collect();
        let ret = f.ret.subst(targs);
        self.signature_for(&params, &ret, closure)
    }

    /// True if a value of this type may be a variant without fields, which
    /// is a small number and not a pointer.
    fn small(&self, ty: &Ty) -> bool {
        match ty {
            Ty::Adt(id, ..) => match &self.program.adts[id.0 as usize].kind {
                AdtKind::Enum(variants) => variants.iter().any(|v| v.fields.is_empty()),
                AdtKind::Struct(_) => false,
            },
            _ => false,
        }
    }

    /// True if no value of this type is a pointer, though it is an enum.
    fn all_small(&self, ty: &Ty) -> bool {
        match ty {
            Ty::Adt(id, ..) => match &self.program.adts[id.0 as usize].kind {
                AdtKind::Enum(variants) => variants.iter().all(|v| v.fields.is_empty()),
                AdtKind::Struct(_) => false,
            },
            _ => false,
        }
    }

    /// How a value of the type lies in its words.
    fn layout(&mut self, ty: &Ty) -> Rc<Layout> {
        let may_be_flat = match ty {
            Ty::Tuple(_) => true,
            Ty::Adt(id, ..) => self.flat_adts[id.0 as usize],
            _ => false,
        };
        let one = |g: &Self| {
            if counted(ty) && !g.all_small(ty) {
                g.one_pointer.clone()
            } else {
                g.one_plain.clone()
            }
        };
        if !may_be_flat {
            return one(self);
        }
        if let Some(layout) = self.layouts.get(ty) {
            return layout.clone();
        }
        let variants: Vec<Vec<Ty>> = match ty {
            Ty::Tuple(items) => vec![items.clone()],
            Ty::Adt(id, _, args) => self.program.adts[id.0 as usize]
                .variants()
                .iter()
                .map(|v| v.fields.iter().map(|t| t.subst(args)).collect())
                .collect(),
            _ => Vec::new(),
        };
        let is_enum = matches!(ty, Ty::Adt(..));
        let mut classes: Vec<Class> = Vec::new();
        for fields in &variants {
            let mut at = 0;
            for field in fields {
                let part = self.layout(field);
                for class in &part.classes {
                    if at == classes.len() {
                        // No variant before this one uses the word: in
                        // them it is 0, which is counted as nothing.
                        classes.push(*class);
                    } else if classes[at] != *class {
                        classes[at] = Class::Mixed;
                    }
                    at += 1;
                }
            }
        }
        if is_enum {
            classes.insert(0, Class::Plain);
        }
        let layout = if classes.len() > MAX_WORDS {
            one(self)
        } else {
            Rc::new(Layout {
                shape: if is_enum {
                    Shape::Enum(variants)
                } else {
                    Shape::Tuple(variants.into_iter().next().unwrap_or_default())
                },
                words: classes.len(),
                refs: classes
                    .iter()
                    .any(|c| matches!(c, Class::Pointer | Class::Mixed)),
                classes,
            })
        };
        self.layouts.insert(ty.clone(), layout.clone());
        layout
    }

    /// How many words a value of the type is.
    fn size(&mut self, ty: &Ty) -> usize {
        self.layout(ty).words
    }

    /// Which words of some fields that lie one after the other are counted
    /// references, as the runtime reads it (`Desc::mask`): a bit for each,
    /// or all bits where bits cannot say it.
    fn mask(&mut self, fields: &[Ty]) -> u64 {
        let mut mask = 0;
        let mut at = 0;
        for field in fields {
            for class in &self.layout(field).classes {
                match class {
                    Class::Plain => {}
                    Class::Pointer if at < 63 => mask |= 1 << at,
                    Class::Pointer | Class::Mixed => return u64::MAX,
                }
                at += 1;
            }
        }
        mask
    }

    fn error(&mut self, what: impl std::fmt::Display) {
        self.errors
            .push(format!("internal error in the native backend: {what}"));
    }

    /// The compiled function for an instance, compiling it later if this is
    /// the first time it is asked for.
    fn instance(&mut self, func: FnId, targs: Vec<Ty>) -> FuncId {
        let key = (func, targs);
        if let Some(id) = self.instances.get(&key) {
            return *id;
        }
        let f = &self.program.fns[func.0 as usize];
        // A lambda takes its closure object as a first argument.
        let sig = self.signature_of_instance(func, &key.1, f.name == "<lambda>");
        let name = format!("tarn${}${}", self.instances.len(), symbol(&f.name));
        let id = match self.module.declare_function(&name, Linkage::Local, &sig) {
            Ok(id) => id,
            Err(e) => {
                self.error(e);
                FuncId::from_u32(0)
            }
        };
        self.instances.insert(key.clone(), id);
        self.queue.push((key, id));
        id
    }

    /// A function of the runtime library.
    fn runtime_fn(&mut self, name: &'static str, params: usize) -> FuncId {
        if let Some(id) = self.runtime.get(name) {
            return *id;
        }
        let sig = self.signature(params);
        let id = self
            .module
            .declare_function(name, Linkage::Import, &sig)
            .expect("declare a runtime function");
        self.runtime.insert(name, id);
        id
    }

    /// A variable of the runtime library.
    fn global(&mut self, name: &'static str) -> DataId {
        if let Some(id) = self.globals.get(name) {
            return *id;
        }
        let id = self
            .module
            .declare_data(name, Linkage::Import, true, false)
            .expect("declare a runtime variable");
        self.globals.insert(name, id);
        id
    }

    /// Compiles everything that has been asked for, including what the
    /// compiled functions ask for in turn, and writes it to the object
    /// file.
    fn drain(&mut self) {
        loop {
            if let Some(((func, targs), id)) = self.queue.pop() {
                let unit = func::compile_instance(self, func, &targs, id);
                self.units.extend(unit);
            } else if let Some(((func, targs), id)) = self.wrappers.pop() {
                let unit = func::compile_wrapper(self, func, &targs, id);
                self.units.extend(unit);
            } else if !self.compile_again() {
                break;
            }
        }
        for unit in std::mem::take(&mut self.units) {
            self.write(unit);
        }
    }

    /// Machine code for a function, and what is known about it only now:
    /// the size of its frame.
    fn compiled(
        &mut self,
        id: FuncId,
        ctx: &mut cranelift_codegen::Context,
        name: &str,
        again: Option<Instance>,
        unnoted: Vec<FuncId>,
    ) -> Option<Unit> {
        if let Err(e) = ctx.compile(self.module.isa(), &mut ControlPlane::default()) {
            let e = format!("`{name}`: {:?}", e.inner);
            self.error(e);
            return None;
        }
        let code = ctx.compiled_code()?;
        // The return address is there when the function is entered; below
        // it come the caller's frame pointer and what Cranelift counts
        // from there down: saved registers, the values that are not in
        // registers, the pieces of `spill`, and the arguments and results
        // that calls pass on the stack.
        let Some(layout) = code.buffer.frame_layout() else {
            self.error(format!("`{name}`: no frame layout"));
            return None;
        };
        let frame = layout.frame_to_fp_offset + 8;
        let unit = Unit {
            id,
            again,
            align: u64::from(code.buffer.min_alignment),
            code: code.buffer.data().to_vec(),
            relocs: code
                .buffer
                .relocs()
                .iter()
                .map(|reloc| ModuleReloc::from_mach_reloc(reloc, &ctx.func, id))
                .collect(),
            frame,
            unnoted,
        };
        if frame > LARGEST_FRAME {
            self.deep.insert(id);
        }
        Some(unit)
    }

    /// Compiles once more the functions that call a deep function without
    /// noting where: they were compiled before its frame was known. True
    /// if there was one. The frame of a function can come out larger the
    /// second time, so this is repeated until nothing changes; a function
    /// that was deep once stays so.
    fn compile_again(&mut self) -> bool {
        if self.deep.is_empty() {
            return false;
        }
        let stale: Vec<usize> = (0..self.units.len())
            .filter(|i| self.units[*i].unnoted.iter().any(|f| self.deep.contains(f)))
            .collect();
        for &at in &stale {
            let id = self.units[at].id;
            let Some((func, targs)) = self.units[at].again.clone() else {
                self.error("a function that cannot be compiled again calls a deep one");
                self.units[at].unnoted.clear();
                continue;
            };
            match func::compile_instance(self, func, &targs, id) {
                Some(unit) => self.units[at] = unit,
                None => self.units[at].unnoted.clear(),
            }
        }
        !stale.is_empty()
    }

    /// Writes a compiled function to the object file.
    fn write(&mut self, unit: Unit) {
        self.frames.largest = self.frames.largest.max(unit.frame);
        if unit.unnoted.iter().any(|f| self.deep.contains(f)) {
            // Its callee was compiled after it was written.
            self.error("a deep function is called without the position of the call");
        }
        let id = if self.deep.contains(&unit.id) {
            self.frames.deep += 1;
            match self.enter_checked(unit.id, unit.frame) {
                Ok(body) => body,
                Err(e) => return self.error(e),
            }
        } else {
            unit.id
        };
        if let Err(e) = self
            .module
            .define_function_bytes(id, unit.align, &unit.code, &unit.relocs)
        {
            self.error(e);
        }
    }

    /// Makes a deep function one that is entered through a check of the
    /// stack, and returns the name its code is to have instead.
    ///
    /// What stands under the function's own name is written here byte by
    /// byte, because nothing may be stored before the check has passed, and
    /// compiled code may store an argument in its frame as its first
    /// instruction. It uses two registers that carry nothing into a call,
    /// and jumps: the function finds its arguments and its return address
    /// where its caller left them.
    ///
    /// ```text
    ///     mov    r11, rsp
    ///     sub    r11, frame
    ///     jb     over                 ; the frame is larger than the address
    ///     movabs r10, tarn_stack_limit
    ///     cmp    r11, [r10]
    ///     jb     over
    ///     jmp    the function
    /// over:
    ///     movabs rdi, tarn_call_pos
    ///     mov    rdi, [rdi]
    ///     movabs rax, tarn_err_stack
    ///     jmp    rax
    /// ```
    ///
    /// The stack pointer of the function will be where `check_stack` wants
    /// that of a function that makes a call: not below the limit. A frame
    /// that would reach below it is never made, as if the caller had found
    /// the stack used up before the call, and the error is reported at the
    /// call that was noted: by `Call` for a function called by name, by
    /// `CallValue` for a lambda or a function used as a value. `main` is
    /// called by name too, from the entry of the program, so for it the
    /// position is its own name. For a test nothing was noted, and the
    /// error has no position.
    /// (The runtime notes nothing either when it calls a hook of `Map`;
    /// those are functions of the library, whose frames are small.)
    fn enter_checked(&mut self, id: FuncId, frame: u32) -> Result<FuncId, String> {
        let decl = self.module.declarations().get_function_decl(id);
        let name = format!("{}$deep", decl.linkage_name(id));
        let sig = decl.signature.clone();
        let body = self
            .module
            .declare_function(&name, Linkage::Local, &sig)
            .map_err(|e| e.to_string())?;
        let frame = i32::try_from(frame).map_err(|_| "a frame of more than 2 GiB")?;
        let limit = self.global("tarn_stack_limit");
        let noted = self.global("tarn_call_pos");
        let fail = self.runtime_fn("tarn_err_stack", 1);

        let mut code: Vec<u8> = Vec::new();
        let mut relocs = Vec::new();
        // Leaves room for an address that the linker fills in.
        let mut address = |code: &mut Vec<u8>, kind, name, addend| {
            relocs.push(ModuleReloc {
                offset: code.len() as u32,
                kind,
                name,
                addend,
            });
            let bytes = if kind == Reloc::Abs8 { 8 } else { 4 };
            code.resize(code.len() + bytes, 0);
        };
        // mov r11, rsp; sub r11, frame; jb over
        code.extend([0x49, 0x89, 0xe3, 0x49, 0x81, 0xeb]);
        code.extend(frame.to_le_bytes());
        code.extend([0x72, 20]);
        // movabs r10, tarn_stack_limit; cmp r11, [r10]; jb over
        code.extend([0x49, 0xba]);
        address(&mut code, Reloc::Abs8, limit.into(), 0);
        code.extend([0x4d, 0x3b, 0x1a, 0x72, 5]);
        // jmp the function
        code.push(0xe9);
        address(&mut code, Reloc::X86CallPCRel4, body.into(), -4);
        // over: movabs rdi, tarn_call_pos; mov rdi, [rdi]
        code.extend([0x48, 0xbf]);
        address(&mut code, Reloc::Abs8, noted.into(), 0);
        code.extend([0x48, 0x8b, 0x3f]);
        // movabs rax, tarn_err_stack; jmp rax
        code.extend([0x48, 0xb8]);
        address(&mut code, Reloc::Abs8, fail.into(), 0);
        code.extend([0xff, 0xe0]);
        self.module
            .define_function_bytes(id, 1, &code, &relocs)
            .map_err(|e| e.to_string())?;
        Ok(body)
    }

    /// A position as the runtime library reads it: file, line and column in
    /// one word. Never 0.
    fn position(&mut self, span: Span) -> i64 {
        let index = match self.files.iter().position(|f| *f == span.file) {
            Some(i) => i,
            None => {
                self.files.push(span.file);
                self.files.len() - 1
            }
        };
        let (line, col) = self.map.file(span.file).line_col(span.lo);
        let line = (line as i64).min((1 << 24) - 1);
        let col = (col as i64).min((1 << 20) - 1);
        ((index as i64) << 44) | (line << 20) | col
    }

    fn define(&mut self, id: DataId, data: &DataDescription) {
        if let Err(e) = self.module.define_data(id, data) {
            self.error(e);
        }
    }

    fn new_data(&mut self, writable: bool) -> DataId {
        self.module
            .declare_anonymous_data(writable, false)
            .expect("declare data")
    }

    /// Data made of 64-bit words, some of which are addresses.
    fn words(&mut self, id: DataId, words: &[Word]) {
        let mut bytes = Vec::with_capacity(words.len() * 8);
        for w in words {
            let n = match w {
                Word::Int(n) => *n,
                Word::Data(_) | Word::Func(_) => 0,
            };
            bytes.extend_from_slice(&n.to_le_bytes());
        }
        let mut data = DataDescription::new();
        data.define(bytes.into_boxed_slice());
        data.set_align(8);
        for (i, w) in words.iter().enumerate() {
            match w {
                Word::Int(_) => {}
                Word::Data(target) => {
                    let gv = self.module.declare_data_in_data(*target, &mut data);
                    data.write_data_addr((i * 8) as u32, gv, 0);
                }
                Word::Func(target) => {
                    let fr = self.module.declare_func_in_data(*target, &mut data);
                    data.write_function_addr((i * 8) as u32, fr);
                }
            }
        }
        self.define(id, &data);
    }

    /// A string in the program's data, laid out as a string object.
    fn string(&mut self, bytes: &[u8]) -> DataId {
        if let Some(id) = self.strings.get(bytes) {
            return *id;
        }
        // The count is written to like any other, so the data is writable.
        let id = self.new_data(true);
        let mut content = Vec::with_capacity(24 + bytes.len());
        content.extend_from_slice(&IMMORTAL.to_le_bytes());
        content.extend_from_slice(&0u64.to_le_bytes());
        content.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        content.extend_from_slice(bytes);
        let mut data = DataDescription::new();
        data.define(content.into_boxed_slice());
        data.set_align(8);
        self.define(id, &data);
        self.strings.insert(bytes.to_vec(), id);
        id
    }

    /// The types of the fields of a struct with the given type arguments.
    fn struct_fields(&self, ty: &Ty) -> Vec<Ty> {
        match ty {
            Ty::Adt(id, _, args) => self.program.adts[id.0 as usize]
                .fields()
                .iter()
                .map(|f| f.ty.subst(args))
                .collect(),
            Ty::Tuple(items) => items.clone(),
            _ => Vec::new(),
        }
    }

    /// The types of the fields of one variant of an enum type.
    fn variant_fields(&self, ty: &Ty, variant: u32) -> Vec<Ty> {
        match ty {
            Ty::Adt(id, _, args) => match self.program.adts[id.0 as usize]
                .variants()
                .get(variant as usize)
            {
                Some(v) => v.fields.iter().map(|t| t.subst(args)).collect(),
                None => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    /// The descriptor of a type.
    fn desc(&mut self, ty: &Ty) -> DataId {
        if let Some(id) = self.descs.get(ty) {
            return *id;
        }
        // Declared before it is filled in: a type may contain itself.
        let id = self.new_data(false);
        self.descs.insert(ty.clone(), id);
        let null = Word::Int(0);
        let layout = self.layout(ty);
        let mut words = match ty {
            Ty::Int => vec![Word::Int(INT), null, null, null, null],
            Ty::Float => vec![Word::Int(FLOAT), null, null, null, null],
            Ty::Bool => vec![Word::Int(BOOL), null, null, null, null],
            Ty::Unit => vec![Word::Int(UNIT), null, null, null, null],
            Ty::Str => vec![Word::Int(STR), null, null, null, null],
            Ty::Fn(..) => vec![Word::Int(FN), null, null, null, null],
            Ty::Never | Ty::Param(..) | Ty::Var(_) | Ty::Error => {
                vec![Word::Int(NEVER), null, null, null, null]
            }
            Ty::List(elem) => {
                let elem = self.desc(elem);
                vec![Word::Int(LIST), null, null, Word::Data(elem), null]
            }
            Ty::Tuple(items) => {
                let fields: Vec<Word> = items.iter().map(|t| Word::Data(self.desc(t))).collect();
                let table = self.new_data(false);
                self.words(table, &fields);
                vec![
                    Word::Int(TUPLE),
                    Word::Int(items.len() as u64),
                    null,
                    Word::Data(table),
                    null,
                ]
            }
            Ty::Adt(adt_id, _, args) => {
                let program = self.program;
                let adt = &program.adts[adt_id.0 as usize];
                let name = Word::Data(self.string(adt.name.as_bytes()));
                match &adt.kind {
                    AdtKind::Struct(fields) => {
                        let mut table_words = Vec::new();
                        for f in fields {
                            table_words.push(Word::Data(self.string(f.name.as_bytes())));
                            table_words.push(Word::Data(self.desc(&f.ty.subst(args))));
                        }
                        let table = self.new_data(false);
                        self.words(table, &table_words);
                        // A map compares, prints and hashes through its
                        // own functions, written in Tarn.
                        let lang = &program.lang;
                        let hooks = match (
                            lang.map == Some(*adt_id),
                            lang.map_eq,
                            lang.map_text,
                            lang.map_hash,
                        ) {
                            (true, Some(eq), Some(text), Some(hash)) => {
                                let fns = [eq, text, hash]
                                    .map(|f| Word::Func(self.instance(f, args.clone())));
                                let hooks = self.new_data(false);
                                self.words(hooks, &fns);
                                Word::Data(hooks)
                            }
                            _ => null,
                        };
                        vec![
                            Word::Int(STRUCT),
                            Word::Int(fields.len() as u64),
                            name,
                            Word::Data(table),
                            hooks,
                        ]
                    }
                    AdtKind::Enum(variants) => {
                        let mut table_words = Vec::new();
                        for v in variants {
                            let fields: Vec<Ty> = v.fields.iter().map(|t| t.subst(args)).collect();
                            let mut record = vec![
                                Word::Data(self.string(v.name.as_bytes())),
                                Word::Int(fields.len() as u64),
                                Word::Int(self.mask(&fields)),
                            ];
                            for t in &fields {
                                record.push(Word::Data(self.desc(t)));
                            }
                            let data = self.new_data(false);
                            self.words(data, &record);
                            table_words.push(Word::Data(data));
                        }
                        let table = self.new_data(false);
                        self.words(table, &table_words);
                        vec![
                            Word::Int(ENUM),
                            Word::Int(variants.len() as u64),
                            name,
                            Word::Data(table),
                            null,
                        ]
                    }
                }
            }
        };
        // The fields of the object, or the words of a flat value.
        let mask = match (&layout.shape, ty) {
            (Shape::Enum(_), _) => self.mask(std::slice::from_ref(ty)),
            (_, Ty::Tuple(_) | Ty::Adt(..)) => {
                let fields = self.struct_fields(ty);
                self.mask(&fields)
            }
            _ => 0,
        };
        words.push(Word::Int(layout.words as u64));
        words.push(Word::Int(u64::from(layout.refs)));
        words.push(Word::Int(mask));
        self.words(id, &words);
        id
    }

    /// The descriptor of a closure object: what its captured values are.
    fn closure_layout(&mut self, captured: &[Ty]) -> DataId {
        if let Some(id) = self.closure_layouts.get(captured) {
            return *id;
        }
        let fields: Vec<Word> = captured.iter().map(|t| Word::Data(self.desc(t))).collect();
        let mask = self.mask(captured);
        let table = self.new_data(false);
        self.words(table, &fields);
        let id = self.new_data(false);
        let null = Word::Int(0);
        self.words(
            id,
            &[
                Word::Int(CLOSURE),
                Word::Int(captured.len() as u64),
                null,
                Word::Data(table),
                null,
                Word::Int(1),
                Word::Int(1),
                Word::Int(mask),
            ],
        );
        self.closure_layouts.insert(captured.to_vec(), id);
        id
    }

    /// The object that a named function is when it is used as a value. All
    /// uses of one instance share it, so a function equals itself.
    fn fn_value(&mut self, func: FnId, targs: Vec<Ty>) -> DataId {
        let key = (func, targs);
        if let Some(id) = self.fn_values.get(&key) {
            return *id;
        }
        let sig = self.signature_of_instance(func, &key.1, true);
        let name = format!("tarn$value${}", self.fn_values.len());
        let wrapper = self
            .module
            .declare_function(&name, Linkage::Local, &sig)
            .expect("declare a function");
        let id = self.new_data(true);
        // A closure object without captured values: count, layout, code.
        let mut data = DataDescription::new();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&IMMORTAL.to_le_bytes());
        bytes.extend_from_slice(&[0u8; 16]);
        data.define(bytes.into_boxed_slice());
        data.set_align(8);
        let fr = self.module.declare_func_in_data(wrapper, &mut data);
        data.write_function_addr(16, fr);
        self.define(id, &data);
        self.fn_values.insert(key.clone(), id);
        self.wrappers.push((key, wrapper));
        id
    }

    /// `tarn_main`, which the runtime library calls.
    fn emit_main(&mut self, entry: Option<FuncId>) -> Result<(), String> {
        let sig = self.signature(0);
        let id = self
            .module
            .declare_function("tarn_main", Linkage::Export, &sig)
            .map_err(|e| e.to_string())?;
        let mut ctx = self.module.make_context();
        ctx.func.signature = sig;
        let mut fb_ctx = cranelift_frontend::FunctionBuilderContext::new();
        let mut b = cranelift_frontend::FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);
        let block = b.create_block();
        b.switch_to_block(block);
        let status = match entry {
            Some(entry) => {
                let callee = self.module.declare_func_in_func(entry, b.func);
                let call = b.ins().call(callee, &[]);
                b.inst_results(call)[0]
            }
            None => b.ins().iconst(types::I64, 0),
        };
        b.ins().return_(&[status]);
        b.seal_all_blocks();
        b.finalize(self.module.target_config());
        self.module
            .define_function(id, &mut ctx)
            .map_err(|e| format!("{e:?}"))?;
        Ok(())
    }

    /// The memory a program for AetherOS brings with it, in MiB: that
    /// system has none to give later. It is zeroed memory that takes no
    /// room in the file.
    fn emit_arena(&mut self, mib: usize) -> Result<(), String> {
        let bytes = mib << 20;
        let arena = self
            .module
            .declare_data("tarn_arena", Linkage::Export, true, false)
            .map_err(|e| e.to_string())?;
        let mut data = DataDescription::new();
        data.define_zeroinit(bytes);
        data.set_align(4096);
        self.define(arena, &data);
        let size = self
            .module
            .declare_data("tarn_arena_size", Linkage::Export, false, false)
            .map_err(|e| e.to_string())?;
        self.words(size, &[Word::Int(bytes as u64)]);
        Ok(())
    }

    /// The tables the runtime library reads: source files and tests.
    fn emit_tables(&mut self, tests: &[FuncId]) -> Result<(), String> {
        let table = self
            .module
            .declare_data("tarn_tests", Linkage::Export, false, false)
            .map_err(|e| e.to_string())?;
        let mut words = vec![Word::Int(tests.len() as u64)];
        words.extend(tests.iter().map(|t| Word::Func(*t)));
        self.words(table, &words);

        // Compiling the queue may still add files; `drain` runs before this
        // and nothing after it refers to a new position.
        self.drain();
        let files = self
            .module
            .declare_data("tarn_files", Linkage::Export, false, false)
            .map_err(|e| e.to_string())?;
        let paths: Vec<Vec<u8>> = self
            .files
            .iter()
            .map(|f| self.map.file(*f).path.clone().into_bytes())
            .collect();
        let mut words: Vec<Word> = paths.iter().map(|p| Word::Data(self.string(p))).collect();
        if words.is_empty() {
            words.push(Word::Int(0));
        }
        self.words(files, &words);
        Ok(())
    }
}

/// One 64-bit word of data.
#[derive(Clone, Copy)]
enum Word {
    Int(u64),
    /// The address of other data.
    Data(DataId),
    /// The address of a function.
    Func(FuncId),
}

/// A function name with only the characters every linker accepts.
fn symbol(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Compiles and links a program into an executable file at `out`.
pub fn build(
    program: &Program,
    map: &SourceMap,
    root: FileId,
    mode: Mode,
    target: &Target,
    out: &Path,
) -> Result<(), String> {
    let object = compile(program, map, root, mode, target)?;
    link(&object, target, out)
}

/// Runs a tool of the build and returns what went wrong, if anything did.
fn tool(command: &mut std::process::Command, what: &str) -> Result<(), String> {
    let name = command.get_program().to_string_lossy().into_owned();
    let output = command
        .output()
        .map_err(|e| format!("cannot run {what} `{name}`: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "{what} failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(())
}

/// A tool named by an environment variable, or its usual name.
fn tool_name(variable: &str, usual: &str) -> std::ffi::OsString {
    std::env::var_os(variable).unwrap_or_else(|| usual.into())
}

/// Links an object file with the runtime library into a static executable.
fn link(object: &[u8], target: &Target, out: &Path) -> Result<(), String> {
    static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("tarn-build-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let result = (|| {
        let object_path = dir.join("program.o");
        let library_path = dir.join("libtarn_rt.a");
        std::fs::write(&object_path, object)
            .map_err(|e| format!("{}: {e}", object_path.display()))?;
        let runtime = match target {
            Target::Linux => RUNTIME,
            Target::AetherOs { .. } => RUNTIME_AETHEROS,
        };
        std::fs::write(&library_path, runtime)
            .map_err(|e| format!("{}: {e}", library_path.display()))?;
        let mut linker = std::process::Command::new(tool_name("TARN_LD", "ld"));
        match target {
            Target::Linux => {
                linker
                    .args([
                        "-static",
                        "-nostdlib",
                        "--gc-sections",
                        "--strip-debug",
                        "-z",
                        "noexecstack",
                        "-o",
                    ])
                    .arg(out)
                    .arg(&object_path)
                    .arg(&library_path);
            }
            Target::AetherOs { sources, .. } => {
                let (crt0, libc) = tinylibc(sources, &dir)?;
                // As AetherOS links its own programs, and without what
                // nothing refers to. The runtime comes before the C
                // library, which it calls.
                linker
                    .args([
                        "-m",
                        "elf_x86_64",
                        "-static",
                        "-nostdlib",
                        "-Ttext=0x400000",
                        "-e",
                        "_start",
                        "--build-id=none",
                        "--gc-sections",
                        "--strip-debug",
                        "-z",
                        "noexecstack",
                        "-o",
                    ])
                    .arg(out)
                    .arg(&crt0)
                    .arg(&object_path)
                    .arg(&library_path)
                    .arg(&libc);
            }
        }
        tool(&mut linker, "the linker")?;
        if matches!(target, Target::AetherOs { .. }) {
            let size = std::fs::metadata(out).map(|m| m.len()).unwrap_or(0);
            if size > AETHEROS_LARGEST_IMAGE {
                let _ = std::fs::remove_file(out);
                return Err(format!(
                    "the program is {size} bytes long; AetherOS loads programs of at most {AETHEROS_LARGEST_IMAGE} bytes"
                ));
            }
        }
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result
}

/// Compiles AetherOS's C library from its sources into `dir`, the way the
/// system's own build does, and returns the startup object and the library.
/// Nothing is written to the source tree.
fn tinylibc(sources: &Path, dir: &Path) -> Result<(PathBuf, PathBuf), String> {
    // The C compiler runs in `dir`, so the path must not depend on where
    // this process is.
    let sources = std::path::absolute(sources).unwrap_or_else(|_| sources.to_path_buf());
    let libc = sources.join("user/libc");
    let start = libc.join("src/crt0.asm");
    if !start.is_file() {
        return Err(format!(
            "{} does not hold the AetherOS sources: there is no user/libc/src/crt0.asm in it",
            sources.display()
        ));
    }
    let mut units: Vec<PathBuf> = std::fs::read_dir(libc.join("src"))
        .map_err(|e| format!("{}: {e}", libc.join("src").display()))?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| path.extension().is_some_and(|e| e == "c"))
        .collect();
    units.sort();

    let crt0 = dir.join("crt0.o");
    tool(
        std::process::Command::new(tool_name("TARN_NASM", "nasm"))
            .args(["-f", "elf64", "-o"])
            .arg(&crt0)
            .arg(&start),
        "the assembler",
    )?;
    // One compiler for each file, all at once: they are most of the time
    // an AetherOS build takes.
    let compiler = tool_name("TARN_CC", "gcc");
    let mut running = Vec::new();
    for unit in &units {
        let object = dir
            .join(unit.file_stem().unwrap_or_default())
            .with_extension("o");
        let child = std::process::Command::new(&compiler)
            .args([
                "-std=c11",
                "-ffreestanding",
                "-fno-builtin",
                "-fno-stack-protector",
                "-fno-stack-check",
                "-m64",
                "-mno-red-zone",
                "-mgeneral-regs-only",
                "-O2",
                "-fno-pie",
                "-fcf-protection=none",
                "-w",
                "-I",
            ])
            .arg(libc.join("include"))
            .arg("-c")
            .arg(unit)
            .arg("-o")
            .arg(&object)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| {
                format!(
                    "cannot run the C compiler `{}`: {e}",
                    compiler.to_string_lossy()
                )
            });
        running.push((object, child));
    }
    let mut objects = Vec::new();
    let mut failure = None;
    for (object, child) in running {
        // Every compiler that was started is waited for, also after a
        // failure.
        match child.and_then(|c| c.wait_with_output().map_err(|e| e.to_string())) {
            Ok(output) if output.status.success() => objects.push(object),
            Ok(output) => {
                failure.get_or_insert(format!(
                    "the C compiler failed:\n{}",
                    String::from_utf8_lossy(&output.stderr)
                ));
            }
            Err(e) => {
                failure.get_or_insert(e);
            }
        }
    }
    if let Some(failure) = failure {
        return Err(failure);
    }
    let archive = dir.join("libc.a");
    tool(
        std::process::Command::new(tool_name("TARN_AR", "ar"))
            .arg("rcs")
            .arg(&archive)
            .args(&objects),
        "the archiver",
    )?;
    Ok((crt0, archive))
}
