//! Calls whose target is reached through another module: a re-export, a
//! crate root, or a file name with a dot in it. Every callee name exists
//! twice, so a correct answer cannot come from the unique-name fallback.

use adaptive_codegraph_core::service::Workspace;

/// `caller file::caller name` for each caller of `symbol`.
fn callers(files: &[(&str, &str)], symbol: &str) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let path = dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let mut ws = Workspace::open(dir.path()).unwrap();
    ws.refresh(true).unwrap();
    let mut out: Vec<String> = ws
        .callers_data(symbol)
        .unwrap()
        .callers
        .iter()
        .map(|c| format!("{}::{}", c.caller.file, c.caller.name))
        .collect();
    out.sort();
    out
}

const PYTHON: &[(&str, &str)] = &[
    ("pkg/__init__.py", "from ._api import *\nfrom ._client import Client as Client\nfrom . import json as json\n"),
    ("pkg/_api.py", "def fetch():\n    pass\n"),
    ("pkg/_client.py", "class Client:\n    def send(self):\n        pass\n"),
    ("pkg/json/__init__.py", "def dumps():\n    pass\n"),
    ("other.py", "def fetch():\n    pass\ndef dumps():\n    pass\nclass Server:\n    def send(self):\n        pass\n"),
    (
        "use.py",
        "import pkg\nimport pkg as p\n\ndef direct():\n    pkg.fetch()\n\ndef alias():\n    p.fetch()\n\ndef variable():\n    c = pkg.Client()\n    c.send()\n\ndef context():\n    with pkg.Client() as c:\n        c.send()\n\ndef typed(c: pkg.Client):\n    c.send()\n\ndef submodule():\n    pkg.json.dumps()\n",
    ),
];

#[test]
fn python_package_reexports() {
    assert_eq!(callers(PYTHON, "pkg/_api.py::fetch"), ["use.py::alias", "use.py::direct"]);
    assert_eq!(
        callers(PYTHON, "Client.send"),
        ["use.py::context", "use.py::typed", "use.py::variable"]
    );
    assert_eq!(callers(PYTHON, "pkg/json/__init__.py::dumps"), ["use.py::submodule"]);
}

#[test]
fn python_names_a_package_does_not_export_stay_unlinked() {
    let mut files = PYTHON.to_vec();
    files.push(("wrong.py", "import pkg\ndef missing():\n    pkg.Server().send()\n"));
    assert_eq!(callers(&files, "Server.send"), [] as [&str; 0]);
}

#[test]
fn rust_crate_root_and_parent_module() {
    let files = [
        ("Cargo.toml", "[workspace]\nmembers = [\"a\", \"b\"]\n"),
        ("a/Cargo.toml", "[package]\nname = \"a\"\n"),
        ("b/Cargo.toml", "[package]\nname = \"b\"\n"),
        (
            "a/src/lib.rs",
            "pub mod shapes;\npub mod util;\npub use util::area_of;\npub fn parse() {}\n",
        ),
        (
            "a/src/shapes/mod.rs",
            "pub mod round;\npub fn scale() {}\npub struct Shape;\nimpl Shape { pub fn draw(&self) {} }\n",
        ),
        ("a/src/util.rs", "pub fn area_of() {}\n"),
        (
            "a/src/shapes/round.rs",
            "use super::{scale, Shape};\nuse crate::parse;\n\
             pub fn from_root() { parse() }\npub fn from_parent() { scale() }\n\
             pub fn full_path() { crate::parse(); super::scale(); crate::area_of(); }\n\
             pub fn method(s: &Shape) { s.draw() }\n\
             #[cfg(test)]\nmod tests {\n    use super::*;\n    use crate::parse;\n    #[test]\n    fn inner() { parse(); from_root(); }\n}\n",
        ),
        (
            "b/src/lib.rs",
            "pub fn parse() {}\npub fn scale() {}\npub fn area_of() {}\npub fn from_root() {}\n\
             pub struct Other;\nimpl Other { pub fn draw(&self) {} }\n",
        ),
        ("b/src/use_a.rs", "pub fn reexport() { a::area_of() }\n"),
    ];
    let round = |names: &[&str]| -> Vec<String> { names.iter().map(|n| format!("a/src/shapes/round.rs::{n}")).collect() };
    assert_eq!(
        callers(&files, "a/src/lib.rs::parse"),
        round(&["from_root", "full_path", "tests::inner"])
    );
    assert_eq!(callers(&files, "a/src/shapes/mod.rs::scale"), round(&["from_parent", "full_path"]));
    assert_eq!(callers(&files, "Shape::draw"), round(&["method"]));
    assert_eq!(callers(&files, "a/src/shapes/round.rs::from_root"), round(&["tests::inner"]));
    let mut area = round(&["full_path"]);
    area.push("b/src/use_a.rs::reexport".into());
    assert_eq!(callers(&files, "a/src/util.rs::area_of"), area);
    assert_eq!(callers(&files, "b/src/lib.rs::parse"), [] as [&str; 0]);
}

#[test]
fn typescript_file_names_with_dots() {
    let files = [
        ("tsconfig.json", "{}"),
        ("src/log/is-level.util.ts", "export function isLevel() {}\n"),
        ("src/log/is-level.service.ts", "export function isLevel() {}\n"),
        ("src/log/index.ts", "export * from './is-level.util.js';\n"),
        (
            "src/a.ts",
            "import { isLevel } from './log/is-level.util';\nexport function a() { isLevel(); }\n",
        ),
        ("src/b.ts", "import { isLevel } from './log';\nexport function b() { isLevel(); }\n"),
        (
            "src/c.ts",
            "import * as log from './log';\nexport function c() { log.isLevel(); }\n",
        ),
        (
            "src/d.ts",
            "import { isLevel } from '@/log/is-level.service';\nexport function d() { isLevel(); }\n",
        ),
    ];
    assert_eq!(
        callers(&files, "src/log/is-level.util.ts::isLevel"),
        ["src/a.ts::a", "src/b.ts::b", "src/c.ts::c"]
    );
    assert_eq!(callers(&files, "src/log/is-level.service.ts::isLevel"), ["src/d.ts::d"]);
}

#[test]
fn package_manifest_that_git_ignores() {
    let files = [
        (".gitignore", "**/package.json\n"),
        ("packages/shape/package.json", "{\"name\": \"shape\"}"),
        ("packages/shape/src/index.ts", "export function make() {}\n"),
        ("packages/other/src/index.ts", "export function make() {}\n"),
        ("app/use.ts", "import * as s from 'shape';\nexport function use() { s.make(); }\n"),
    ];
    assert_eq!(callers(&files, "packages/shape/src/index.ts::make"), ["app/use.ts::use"]);
}

/// Two types with one name: the import decides, wherever the caller is.
#[test]
fn types_that_share_a_name() {
    let files = [
        ("v1/client.ts", "export class Client { send() {} close() {} }\nexport function make(): Client { return new Client(); }\n"),
        ("v2/client.ts", "export class Client { send() {} }\nexport function make(): Client { return new Client(); }\n"),
        ("v2/holder.ts", "import { Client } from './client';\nexport class Holder { client: Client; }\n"),
        (
            "app/one.ts",
            "import { Client } from '../v1/client';\nexport function one(c: Client) { c.send(); }\nexport function built() { const c = new Client(); c.send(); }\n",
        ),
        (
            "app/two.ts",
            "import { Client, make } from '../v2/client';\nimport { Holder } from '../v2/holder';\n\
             export function two(c: Client) { c.send(); }\n\
             export function made() { const c = make(); c.send(); }\n\
             export function held(h: Holder) { h.client.send(); }\n\
             export function absent(c: Client) { c.close(); }\n",
        ),
    ];
    assert_eq!(
        callers(&files, "v1/client.ts::Client::send"),
        ["app/one.ts::built", "app/one.ts::one"]
    );
    assert_eq!(
        callers(&files, "v2/client.ts::Client::send"),
        ["app/two.ts::held", "app/two.ts::made", "app/two.ts::two"]
    );
    assert_eq!(callers(&files, "v1/client.ts::Client::close"), [] as [&str; 0]);
}

/// An `impl` block may stand in another file than its type.
#[test]
fn rust_types_that_share_a_name() {
    let files = [
        ("Cargo.toml", "[workspace]\nmembers = [\"a\", \"b\"]\n"),
        ("a/Cargo.toml", "[package]\nname = \"a\"\n"),
        ("b/Cargo.toml", "[package]\nname = \"b\"\n"),
        (
            "a/src/lib.rs",
            "mod extra;\npub struct Matcher;\nimpl Matcher { pub fn new() -> Self { Matcher } }\n",
        ),
        ("a/src/extra.rs", "use crate::Matcher;\nimpl Matcher { pub fn run(&self) {} }\n"),
        (
            "b/src/lib.rs",
            "pub struct Matcher;\nimpl Matcher { pub fn new() -> Self { Matcher } pub fn run(&self) {} }\n",
        ),
        (
            "c/src/use_a.rs",
            "use a::Matcher;\npub fn go() { let m = Matcher::new(); m.run(); }\n",
        ),
    ];
    assert_eq!(callers(&files, "a/src/lib.rs::Matcher::new"), ["c/src/use_a.rs::go"]);
    assert_eq!(callers(&files, "a/src/extra.rs::Matcher::run"), ["c/src/use_a.rs::go"]);
    assert_eq!(callers(&files, "b/src/lib.rs::Matcher::run"), [] as [&str; 0]);
}

/// `class Blueprint(Base)` where the base is another class `Blueprint`.
#[test]
fn a_type_that_extends_its_namesake() {
    let files = [
        ("pkg/__init__.py", "from .blue import Blue as Blue\n"),
        ("pkg/base/__init__.py", ""),
        (
            "pkg/base/blue.py",
            "class Root:\n    def ping(self):\n        pass\nclass Blue(Root):\n    def paint(self):\n        pass\n",
        ),
        (
            "pkg/blue.py",
            "from .base.blue import Blue as BaseBlue\nclass Blue(BaseBlue):\n    def own(self):\n        pass\n",
        ),
        (
            "other/blue.py",
            "class Wall:\n    def ping(self):\n        pass\nclass Blue(Wall):\n    def paint(self):\n        pass\n",
        ),
        ("use.py", "import pkg\ndef go():\n    b = pkg.Blue()\n    b.paint()\n    b.ping()\n"),
        ("use_other.py", "from other.blue import Blue\ndef wall(b: Blue):\n    b.ping()\n"),
    ];
    assert_eq!(callers(&files, "pkg/base/blue.py::Blue::paint"), ["use.py::go"]);
    assert_eq!(callers(&files, "Root.ping"), ["use.py::go"]);
    assert_eq!(callers(&files, "Wall.ping"), ["use_other.py::wall"]);
}

#[test]
fn typescript_export_aliases() {
    let files = [
        ("tsconfig.json", "{}"),
        ("src/base.ts", "class App { route() {} }\nexport { App as AppBase };\n"),
        (
            "src/app.ts",
            "import { AppBase } from './base';\nexport class App extends AppBase {}\n",
        ),
        ("src/other.ts", "export class Other { route() {} }\nexport function parse() {}\n"),
        ("src/core.ts", "export function parse() {}\n"),
        (
            "src/index.ts",
            "import * as ns from './core';\nexport * as core from './core';\nexport { ns as default };\n",
        ),
        (
            "src/use.ts",
            "import { App } from './app';\nimport * as lib from './index';\nimport def from './index';\n\
             export function inherited() { const a = new App(); a.route(); }\n\
             export function namespace() { lib.core.parse(); }\n\
             export function byDefault() { def.parse(); }\n",
        ),
    ];
    assert_eq!(callers(&files, "src/base.ts::App::route"), ["src/use.ts::inherited"]);
    assert_eq!(
        callers(&files, "src/core.ts::parse"),
        ["src/use.ts::byDefault", "src/use.ts::namespace"]
    );
}
