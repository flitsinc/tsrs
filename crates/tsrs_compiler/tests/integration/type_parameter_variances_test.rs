// `Checker::get_type_parameter_variances_exported`, which has no Go counterpart: the variance the checker measures for
// each of a generic type's own type parameters, read for a module's exported types.

use std::sync::Arc;

use tsrs_ast::Symbol;
use tsrs_checker::{SignatureKind, VarianceFlags};
use tsrs_compiler::{CheckerHandle, Context, ProgramOptions, new_compiler_host, new_program};
use tsrs_core::P;
use tsrs_tsoptions::{self as tsoptions, ParseConfigHost};
use tsrs_vfs::{FS, vfstest};

struct ConfigHost {
    fs: Arc<dyn FS>,
}

impl ParseConfigHost for ConfigHost {
    fn fs(&self) -> &dyn FS {
        &*self.fs
    }
    fn get_current_directory(&self) -> &'static str {
        "/"
    }
}

/// A checker for a program of `/src/a.ts` alone, and the module's symbol.
fn checked(source: &str) -> (CheckerHandle, P<Symbol>) {
    let files = [
        (
            "/src/tsconfig.json",
            r#"{"compilerOptions":{"noLib":true,"strict":true},"files":["a.ts"]}"#,
        ),
        ("/src/a.ts", source),
    ];
    let fs: Arc<dyn FS> = Arc::new(vfstest::from_map(files, true));
    let config_host: &'static ConfigHost = Box::leak(Box::new(ConfigHost { fs: Arc::clone(&fs) }));
    let (config, diagnostics) = tsoptions::get_parsed_command_line_of_config_file(
        "/src/tsconfig.json",
        None,
        None,
        config_host,
        None,
    );
    assert_eq!(diagnostics, [] as [P<tsrs_ast::Diagnostic>; 0]);
    let program = new_program(ProgramOptions::new(
        P::new(config.unwrap()),
        new_compiler_host("/", fs, "", None, None, None),
    ));
    let file = program.get_source_file("/src/a.ts").expect("the module");
    let mut checker = program.get_type_checker(&Context::default());
    let module = checker.get_symbol_of_node_exported(file.as_node()).expect("a module symbol");
    (checker, module)
}

/// The variances the checker measures for `symbol`, checked to pair with its own type parameters.
fn variances_for(checker: &mut CheckerHandle, symbol: P<Symbol>) -> Vec<VarianceFlags> {
    let variances = checker.get_type_parameter_variances_exported(symbol).to_vec();
    let parameters =
        checker.get_local_type_parameters_of_class_or_interface_or_type_alias_exported(symbol);
    assert!(
        variances.is_empty() || variances.len() == parameters.len(),
        "{}: {} variances for {} parameters",
        symbol.name(),
        variances.len(),
        parameters.len()
    );
    variances
}

/// Each export of `/src/a.ts` by name, with the variances the checker measures for it.
fn variances_of(source: &str) -> Vec<(String, Vec<VarianceFlags>)> {
    let (mut checker, module) = checked(source);
    let mut listed = Vec::new();
    for export in checker.get_exports_of_module_exported(module) {
        let variances = variances_for(&mut checker, export);
        listed.push((export.name().to_string(), variances));
    }
    listed.sort();
    listed
}

fn expect(source: &str, expected: &[(&str, &[VarianceFlags])]) {
    let expected: Vec<(String, Vec<VarianceFlags>)> =
        expected.iter().map(|(name, flags)| ((*name).to_string(), flags.to_vec())).collect();
    assert_eq!(variances_of(source), expected, "{source}");
}

/// A type that only names a private type reads that type's variance, so a change to the private type alone changes
/// the exported one's.
#[test]
fn variance_follows_a_private_type() {
    let reader = "type Box<T> = { get(): T };\nexport type Reader<T> = Box<T>;\n";
    expect(reader, &[("Reader", &[VarianceFlags::Covariant])]);
    let writable =
        "type Box<T> = { get(): T; set: (v: T) => void };\nexport type Reader<T> = Box<T>;\n";
    expect(writable, &[("Reader", &[VarianceFlags::Invariant])]);
    // A method's parameter is compared both ways, so a method that takes `T` leaves the type covariant.
    let method = "type Box<T> = { get(): T; set(v: T): void };\nexport type Reader<T> = Box<T>;\n";
    expect(method, &[("Reader", &[VarianceFlags::Covariant])]);
    // Two instantiations of `Reader` are related by `Reader`'s own measure, which reads `Box`'s body, so a modifier
    // on the private type does not reach it: `Reader<string>` stands for `Reader<string | number>`, as in TypeScript.
    let marked = "type Box<in out T> = { get(): T };\nexport type Reader<T> = Box<T>;\n";
    expect(marked, &[("Reader", &[VarianceFlags::Covariant])]);
}

/// Interfaces, classes and aliases, measured or declared, each parameter in order.
#[test]
fn each_kind_of_generic_type_reads_its_own_parameters() {
    expect(
        r"
export interface Source<T> { read(): T }
export interface Sink<T> { write: (value: T) => void }
export interface Merged<A> { first: A }
export interface Merged<A> { second: (value: A) => void }
export class Cell<T, U> { value!: T; other!: { item: U } }
export class Declared<in out T> { value!: T }
export type Unused<T> = string;
export type Method<T> = { take(value: T): void };
export type Pair<A, B = A> = { first: A; write: (value: B) => void };
export interface Plain { value: string }
export enum Color { Red }
export const value = 1;
",
        &[
            ("Cell", &[VarianceFlags::Covariant, VarianceFlags::Covariant]),
            ("Color", &[]),
            ("Declared", &[VarianceFlags::Invariant]),
            ("Merged", &[VarianceFlags::Invariant]),
            ("Method", &[VarianceFlags::Bivariant]),
            ("Pair", &[VarianceFlags::Covariant, VarianceFlags::Contravariant]),
            ("Plain", &[]),
            ("Sink", &[VarianceFlags::Contravariant]),
            ("Source", &[VarianceFlags::Covariant]),
            ("Unused", &[VarianceFlags::Independent]),
            ("value", &[]),
        ],
    );
}

/// A class declared inside a generic function takes the function's type parameters too, outer ones first: only the
/// class's own are read, as its own type parameters list them.
#[test]
fn a_local_class_reads_only_its_own_parameters() {
    let (mut checker, module) = checked(
        "export function make<O>() {\n    class Local<T> { outer!: O; write!: (value: T) => void }\n    return Local;\n}\n",
    );
    let make = checker.get_exports_of_module_exported(module)[0];
    let make_type = checker.get_type_of_symbol_exported(make);
    let signature = checker.get_signatures_of_type_exported(make_type, SignatureKind::Call)[0];
    let local = checker
        .get_return_type_of_signature_exported(signature)
        .symbol()
        .expect("the class's constructor type has its symbol");
    assert_eq!(local.name(), "Local");
    assert_eq!(variances_for(&mut checker, local), [VarianceFlags::Contravariant]);
}
