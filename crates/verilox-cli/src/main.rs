// SPDX-License-Identifier: Apache-2.0
//! `verilox` command-line interface.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use verilox::diag::{Diagnostic, Severity};
use verilox::span::Span;
use verilox::span::{FileId, SourceDb};
use verilox::syntax::{self, Define, KeywordVersion, Options, ParseOptions};
use verilox::{analysis, codegen, elab, hir};

#[derive(Parser)]
#[command(
    name = "verilox",
    version,
    about = "Parser, elaborator and analyzer for Verilog and SystemVerilog"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Parse files and report diagnostics.
    Parse(SourceArgs),
    /// Print the syntax tree of each file.
    DumpCst(SourceArgs),
    /// Print each file after preprocessing.
    Preprocess(SourceArgs),
    /// Elaborate the design and report diagnostics.
    Elab(ElabArgs),
    /// Print the instance hierarchy.
    Hier(DesignArgs),
    /// Report drivers and loads, registers, latches, memories and dataflow
    /// warnings.
    Dataflow(DataflowArgs),
    /// Print the fan-in or fan-out cone of a signal.
    Cone(ConeArgs),
    /// Print the state machines: states, reset state and transitions.
    Fsm(FsmArgs),
    /// Print the sources normalized, or the elaborated design as Verilog.
    Emit(EmitArgs),
}

#[derive(Args)]
struct EmitArgs {
    #[command(flatten)]
    design: DesignArgs,
    /// Print one module per specialization with generate blocks flattened.
    #[arg(long, conflicts_with = "rtlil")]
    elaborated: bool,
    /// Print the elaborated design as RTLIL, for Yosys's read_rtlil.
    #[arg(long)]
    rtlil: bool,
}

#[derive(Args)]
struct DesignArgs {
    #[command(flatten)]
    sources: SourceArgs,
    /// Top module; repeat for several. Default: every module that is never
    /// instantiated.
    #[arg(long)]
    top: Vec<String>,
    /// Library file whose modules resolve instances but are never tops.
    #[arg(short = 'v', long = "library")]
    library: Vec<PathBuf>,
    /// Treat undefined modules as black-box cells.
    #[arg(long)]
    blackbox_unknown: bool,
}

#[derive(Args)]
struct DataflowArgs {
    #[command(flatten)]
    design: DesignArgs,
    /// Print the dataflow as JSON.
    #[arg(long)]
    json: bool,
    /// Print the signal graph in Graphviz DOT.
    #[arg(long, conflicts_with = "json")]
    dot: bool,
}

#[derive(Args)]
struct FsmArgs {
    #[command(flatten)]
    design: DesignArgs,
    /// Print the state graphs in Graphviz DOT.
    #[arg(long)]
    dot: bool,
}

#[derive(Args)]
struct ConeArgs {
    #[command(flatten)]
    design: DesignArgs,
    /// Hierarchical signal name, such as `top.u0.y`.
    #[arg(long)]
    signal: String,
    /// Follow loads instead of drivers.
    #[arg(long)]
    fanout: bool,
}

#[derive(Args)]
struct ElabArgs {
    #[command(flatten)]
    design: DesignArgs,
    /// Print instances, parameters, ports, generate scopes and signals.
    #[arg(long)]
    dump: bool,
    /// Print the elaborated design as JSON.
    #[arg(long, conflicts_with = "dump")]
    dump_json: bool,
}

#[derive(Args)]
struct SourceArgs {
    /// Source files. Verilog-style `+incdir+DIR` and `+define+NAME=VALUE`
    /// arguments are accepted too.
    files: Vec<PathBuf>,
    /// Include directory.
    #[arg(short = 'I', long = "include")]
    include: Vec<PathBuf>,
    /// Macro definition, NAME or NAME=VALUE.
    #[arg(short = 'D', long = "define")]
    define: Vec<String>,
    /// File list with one source file or option per line.
    #[arg(short = 'f')]
    file_list: Vec<PathBuf>,
    /// Keyword set, such as 1364-2005 or 1800-2023.
    #[arg(long, default_value = "1800-2023")]
    std: String,
    /// Report verification constructs as errors.
    #[arg(long)]
    strict: bool,
}

struct Sources {
    files: Vec<PathBuf>,
    options: Options,
    strict: bool,
}

fn define(text: &str) -> Define {
    match text.split_once('=') {
        Some((name, value)) => Define {
            name: name.to_string(),
            value: Some(value.to_string()),
        },
        None => Define {
            name: text.to_string(),
            value: None,
        },
    }
}

/// Applies one Verilog-style argument; returns false if it is a plain file.
fn plus_arg(arg: &str, sources: &mut Sources) -> bool {
    if let Some(rest) = arg.strip_prefix("+incdir+") {
        sources
            .options
            .include_dirs
            .extend(rest.split('+').filter(|s| !s.is_empty()).map(PathBuf::from));
        true
    } else if let Some(rest) = arg.strip_prefix("+define+") {
        sources
            .options
            .defines
            .extend(rest.split('+').filter(|s| !s.is_empty()).map(define));
        true
    } else {
        arg.starts_with('+')
    }
}

fn read_file_list(path: &Path, sources: &mut Sources) -> Result<(), String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let base = path.parent().unwrap_or(Path::new("."));
    for line in text.lines() {
        let line = line.split("//").next().unwrap_or("").trim();
        for word in line.split_whitespace() {
            if plus_arg(word, sources) {
                continue;
            }
            if let Some(dir) = word.strip_prefix("-I") {
                sources.options.include_dirs.push(base.join(dir));
            } else if let Some(d) = word.strip_prefix("-D") {
                sources.options.defines.push(define(d));
            } else if !word.starts_with('-') {
                sources.files.push(base.join(word));
            }
        }
    }
    Ok(())
}

fn collect(args: &SourceArgs) -> Result<Sources, String> {
    let version = KeywordVersion::from_spec(&args.std)
        .ok_or_else(|| format!("unknown --std '{}'", args.std))?;
    let mut options = Options::default();
    options.defines = args.define.iter().map(|d| define(d)).collect();
    options.include_dirs.clone_from(&args.include);
    options.keyword_version = version;
    let mut sources = Sources {
        files: Vec::new(),
        options,
        strict: args.strict,
    };
    for list in &args.file_list {
        read_file_list(list, &mut sources)?;
    }
    for file in &args.files {
        let text = file.to_string_lossy();
        if !plus_arg(&text, &mut sources) {
            sources.files.push(file.clone());
        }
    }
    if sources.files.is_empty() {
        return Err("no source files given".into());
    }
    Ok(sources)
}

fn report(db: &SourceDb, diags: &[Diagnostic]) -> (usize, usize) {
    let mut errors = 0;
    let mut warnings = 0;
    for d in diags {
        match d.severity() {
            Severity::Error => errors += 1,
            Severity::Warning => warnings += 1,
            Severity::Note => {}
        }
        eprintln!("{}", d.render(db));
    }
    (errors, warnings)
}

fn load(db: &mut SourceDb, path: &Path) -> Result<FileId, String> {
    db.load(path)
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn finish(errors: usize, warnings: usize) -> bool {
    if errors + warnings > 0 {
        eprintln!("{errors} error(s), {warnings} warning(s)");
    }
    errors == 0
}

struct Built {
    db: SourceDb,
    diags: Vec<Diagnostic>,
    design: elab::Design,
    lib: hir::Library,
}

fn build(args: &DesignArgs) -> Result<Built, String> {
    let s = collect(&args.sources)?;
    let mut sources = verilox::Sources::default();
    sources.files = s.files;
    sources.libraries.clone_from(&args.library);
    sources.include_dirs = s.options.include_dirs;
    sources.defines = s.options.defines;
    sources.keywords = s.options.keyword_version;
    sources.strict = s.strict;
    sources.tops.clone_from(&args.top);
    sources.blackbox_unknown = args.blackbox_unknown;
    let c = verilox::compile(&sources).map_err(|e| e.to_string())?;
    Ok(Built {
        db: c.db,
        diags: c.diagnostics,
        design: c.design,
        lib: c.library,
    })
}

fn elaborate(args: &ElabArgs) -> Result<bool, String> {
    let b = build(&args.design)?;
    if args.dump_json {
        print!("{}", elab::to_json(&b.design));
    } else if args.dump {
        print!("{}", elab::to_text(&b.design));
    }
    let (e, w) = report(&b.db, &b.diags);
    Ok(finish(e, w))
}

fn hierarchy(args: &DesignArgs) -> Result<bool, String> {
    let b = build(args)?;
    for id in b.design.preorder() {
        let inst = &b.design[id];
        let depth = std::iter::successors(inst.parent, |p| b.design[*p].parent).count();
        println!("{}{} ({})", "  ".repeat(depth), inst.path, inst.definition);
    }
    let (e, w) = report(&b.db, &b.diags);
    Ok(finish(e, w))
}

fn location(db: &SourceDb, span: Span) -> String {
    let l = db.location(span);
    format!("{}:{}:{}", l.name, l.pos.line, l.pos.col)
}

fn dataflow(args: &DataflowArgs) -> Result<bool, String> {
    let mut b = build(&args.design)?;
    let df = analysis::analyze(&b.design);
    let loc = |s: Span| location(&b.db, s);
    if args.json {
        print!("{}", analysis::to_json(&b.design, &df, &loc));
    } else if args.dot {
        print!("{}", analysis::to_dot(&b.design, &df));
    } else {
        print!("{}", analysis::to_text(&b.design, &df, &loc));
    }
    b.diags.extend(df.diagnostics.iter().cloned());
    let (e, w) = report(&b.db, &b.diags);
    Ok(finish(e, w))
}

fn cone(args: &ConeArgs) -> Result<bool, String> {
    let b = build(&args.design)?;
    let sig = b
        .design
        .find_signal(&args.signal)
        .ok_or_else(|| format!("no signal '{}' in the design", args.signal))?;
    let df = analysis::analyze(&b.design);
    let name = |s: &elab::SignalId| analysis::signal_name(&b.design, *s, 0, u32::MAX);
    if args.fanout {
        for s in df.fan_out(&b.design, sig) {
            println!("{}", name(&s));
        }
    } else {
        let fan_in = df.fan_in(sig);
        for s in &fan_in.signals {
            println!("{}", name(s));
        }
        for c in fan_in.cells {
            println!("cell {}", b.design[c].path);
        }
    }
    let (e, w) = report(&b.db, &b.diags);
    Ok(finish(e, w))
}

fn fsm(args: &FsmArgs) -> Result<bool, String> {
    let b = build(&args.design)?;
    let df = analysis::analyze(&b.design);
    let fsms = analysis::state_machines(&b.design, &df);
    if args.dot {
        print!("{}", analysis::fsm_dot(&b.design, &fsms));
    } else {
        print!("{}", analysis::fsm_text(&b.design, &fsms));
    }
    let (e, w) = report(&b.db, &b.diags);
    Ok(finish(e, w))
}

fn emit(args: &EmitArgs) -> Result<bool, String> {
    let mut b = build(&args.design)?;
    if args.rtlil {
        let out = codegen::emit_rtlil(&b.design);
        print!("{}", out.text);
        b.diags.extend(out.diagnostics);
    } else if args.elaborated {
        let out = codegen::emit_elaborated(&b.design, &b.lib);
        print!("{}", out.text);
        b.diags.extend(out.diagnostics);
    } else {
        for unit in b.lib.units.iter().filter(|u| !u.library) {
            print!("{}", codegen::emit(&unit.root));
        }
    }
    let (e, w) = report(&b.db, &b.diags);
    Ok(finish(e, w))
}

fn run(command: &Command) -> Result<bool, String> {
    let (args, mode) = match command {
        Command::Parse(a) => (a, 0),
        Command::DumpCst(a) => (a, 1),
        Command::Preprocess(a) => (a, 2),
        Command::Elab(a) => return elaborate(a),
        Command::Hier(a) => return hierarchy(a),
        Command::Dataflow(a) => return dataflow(a),
        Command::Cone(a) => return cone(a),
        Command::Fsm(a) => return fsm(a),
        Command::Emit(a) => return emit(a),
    };
    let sources = collect(args)?;
    let mut errors = 0;
    let mut warnings = 0;
    let mut db = SourceDb::new();
    let mut files = Vec::new();
    for path in &sources.files {
        files.push(load(&mut db, path)?);
    }
    for pp in syntax::preprocess_all(&mut db, &files, &sources.options) {
        let mut diags = pp.diagnostics.clone();
        if mode == 2 {
            print!("{}", pp.expanded_text(&db));
        } else {
            let mut parse_options = ParseOptions::default();
            parse_options.strict = sources.strict;
            let tree = syntax::parse(&db, &pp, &parse_options);
            if mode == 1 {
                print!("{}", tree.debug_tree());
            }
            diags.extend(tree.diagnostics);
        }
        let (e, w) = report(&db, &diags);
        errors += e;
        warnings += w;
    }
    Ok(finish(errors, warnings))
}

/// Stack for the worker thread. Long operator chains make deep syntax trees
/// that every stage walks recursively; the space is reserved, and only the
/// part that is used is committed.
const STACK: usize = 1 << 30;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let worker = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(move || run(&cli.command));
    match worker.map(|h| h.join()) {
        Ok(Ok(Ok(true))) => ExitCode::SUCCESS,
        Ok(Ok(Ok(false))) => ExitCode::from(1),
        Ok(Ok(Err(e))) => {
            eprintln!("error: {e}");
            ExitCode::from(2)
        }
        Ok(Err(_)) => ExitCode::from(101),
        Err(e) => {
            eprintln!("error: cannot start the worker thread: {e}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    #[test]
    fn arguments_are_consistent() {
        super::Cli::command().debug_assert();
    }
}
