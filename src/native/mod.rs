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
//! Every value is one 64-bit word (see `runtime/src/lib.rs` for the layout
//! of objects), so a function with `n` parameters has `n` integer arguments
//! and one integer result, whatever their types.

mod func;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use cranelift_codegen::ir::{self, AbiParam, InstBuilder, types};
use cranelift_codegen::isa::CallConv;
use cranelift_codegen::settings::{self, Configurable};
use cranelift_module::{DataDescription, DataId, FuncId, Linkage, Module, default_libcall_names};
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
    descs: HashMap<Ty, DataId>,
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
        descs: HashMap::new(),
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
    g.module
        .finish()
        .emit()
        .map_err(|e| format!("writing the object file: {e}"))
}

impl<'p> Gen<'p> {
    /// A signature of `params` words in and one word out.
    fn signature(&self, params: usize) -> ir::Signature {
        let mut sig = ir::Signature::new(CallConv::SystemV);
        sig.params.resize(params, AbiParam::new(types::I64));
        sig.returns.push(AbiParam::new(types::I64));
        sig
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
        let params = f.params as usize + usize::from(f.name == "<lambda>");
        let name = format!("tarn${}${}", self.instances.len(), symbol(&f.name));
        let sig = self.signature(params);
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
    /// compiled functions ask for in turn.
    fn drain(&mut self) {
        loop {
            if let Some(((func, targs), id)) = self.queue.pop() {
                func::compile_instance(self, func, &targs, id);
            } else if let Some(((func, targs), id)) = self.wrappers.pop() {
                func::compile_wrapper(self, func, &targs, id);
            } else {
                break;
            }
        }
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
        let words = match ty {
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
                            let mut record = vec![
                                Word::Data(self.string(v.name.as_bytes())),
                                Word::Int(v.fields.len() as u64),
                            ];
                            for t in &v.fields {
                                record.push(Word::Data(self.desc(&t.subst(args))));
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
        self.words(id, &words);
        id
    }

    /// The descriptor of a closure object: what its captured values are.
    fn closure_layout(&mut self, captured: &[Ty]) -> DataId {
        if let Some(id) = self.closure_layouts.get(captured) {
            return *id;
        }
        let fields: Vec<Word> = captured.iter().map(|t| Word::Data(self.desc(t))).collect();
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
        let params = self.program.fns[func.0 as usize].params as usize;
        let sig = self.signature(params + 1);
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
