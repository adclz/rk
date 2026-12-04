// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! What `rk test` writes: the component it ran, named after the project,
//! what a failed test wrote, and which tests a name runs.

use std::process::Command;

mod common;

use common::{Builds, tests_cache};

fn rk(args: &[&str], ws: &std::path::Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_rk"))
        .arg("--workspace")
        .arg(ws)
        .args(args)
        .env("RK_STDLIB_PATH", "")
        .env("RK_HOME", ws.join("home"))
        .env("RK_CACHE_DIR", tests_cache())
        .output()
        .expect("run rk")
}

/// [`rk`] with the standard library built into the compiler, as a user
/// runs it.
fn rk_with_std(args: &[&str], ws: &std::path::Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_rk"))
        .arg("--workspace")
        .arg(ws)
        .args(args)
        .env_remove("RK_STDLIB_PATH")
        .env("RK_HOME", ws.join("home"))
        .env("RK_CACHE_DIR", tests_cache())
        .output()
        .expect("run rk")
}

/// The tests run on the component, which lands in the `test/` folder of the
/// workspace's build folder, in the cache, with no core module: the debug
/// build, which also tells its host where each raise is, so no other command
/// writes it. Nothing is written in the workspace.
#[test]
fn rk_test_writes_the_component_it_ran() {
    let ws = tempfile::tempdir().unwrap();
    std::fs::write(
        ws.path().join("config.toml"),
        "[project]\nname = \"Plant_A\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(
        ws.path().join("main.st"),
        r#"
{test}
FUNCTION test_passes
END_FUNCTION
"#,
    )
    .unwrap();
    let builds = Builds::of(ws.path());
    let out = rk(&["test"], ws.path());
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let mut held: Vec<String> = std::fs::read_dir(ws.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    held.sort();
    assert_eq!(held, ["config.toml", "main.st"]);
    let built = builds.dir().join("test");
    let component = std::fs::read(built.join("Plant_A.wasm")).expect("the component");
    assert!(wasmparser::Parser::is_component(&component));
    assert!(!built.join("core.wasm").exists(), "and no core module");
    assert!(!built.join("wit").exists(), "and no WIT beside it");
    let wit_parser::decoding::DecodedWasm::Component(resolve, world) =
        wit_parser::decoding::decode(&component).expect("the binary's types")
    else {
        panic!("a component, not a WIT package");
    };
    let imports: Vec<String> = resolve.worlds[world]
        .imports
        .keys()
        .map(|key| resolve.name_world_key(key))
        .collect();
    assert!(
        imports.iter().any(|name| name == "rk:test/raise@0.1.0"),
        "{imports:?}"
    );
    assert!(
        !builds.dir().join("Plant_A.wasm").exists(),
        "what `rk compile` writes is left alone"
    );
}

/// What a failed test wrote is under its failure in the report, on its
/// line in the concise format, and the record's `output` in `json-lines`.
/// A test that passes shows none.
#[test]
fn rk_test_shows_what_a_failed_test_wrote() {
    let ws = tempfile::tempdir().unwrap();
    std::fs::write(
        ws.path().join("config.toml"),
        "[project]\nname = \"plant\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    // The standard library's console, which writes through WASI's command
    // line, its binary typing the imports.
    std::fs::write(
        ws.path().join("main.st"),
        r#"
USING Std.Console;

CONFIGURATION Plant
VAR_GLOBAL out : STDOUT; err : STDERR; END_VAR
END_CONFIGURATION

{test}
FUNCTION test_pressure
VAR_EXTERNAL out : STDOUT; err : STDERR; END_VAR
    out(REQ := TRUE, IN := 'reading the sensor$N');
    err(REQ := TRUE, IN := 'pressure is high$N');
    __RAISE('pressure over 3 bar');
END_FUNCTION

{test}
FUNCTION test_quiet
VAR_EXTERNAL out : STDOUT; END_VAR
    out(REQ := TRUE, IN := 'not shown$N');
END_FUNCTION
"#,
    )
    .unwrap();
    let _builds = Builds::of(ws.path());

    let out = rk_with_std(&["test"], ws.path());
    assert!(!out.status.success(), "a test fails");
    let full = String::from_utf8_lossy(&out.stdout);
    assert!(
        full.contains("             output:\n               reading the sensor\n               pressure is high\n"),
        "{full}"
    );
    assert!(!full.contains("not shown"), "{full}");

    let out = rk_with_std(&["--output-format", "concise", "test"], ws.path());
    let concise = String::from_utf8_lossy(&out.stdout);
    assert!(
        concise.contains(r#" [output: "reading the sensor\npressure is high\n"]"#),
        "{concise}"
    );

    let out = rk_with_std(&["--output-format", "json-lines", "test"], ws.path());
    let lines = String::from_utf8_lossy(&out.stdout);
    assert!(
        lines.contains(r#""output":"reading the sensor\npressure is high\n""#),
        "{lines}"
    );
}

/// A name runs the test of that whole name, in any case: what the editor's
/// lens passes, so a click runs that test alone. A namespace's name runs
/// every test inside it, and a name that selects no test fails the run.
#[test]
fn rk_test_runs_the_test_it_names() {
    let ws = tempfile::tempdir().unwrap();
    std::fs::write(
        ws.path().join("config.toml"),
        "[project]\nname = \"plant\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(
        ws.path().join("main.st"),
        r#"
{test}
FUNCTION t_add
END_FUNCTION

{test}
FUNCTION t_add_more
END_FUNCTION

NAMESPACE Ns
{test}
FUNCTION t_add
END_FUNCTION
END_NAMESPACE
"#,
    )
    .unwrap();
    let _builds = Builds::of(ws.path());
    let ran = |args: &[&str]| -> Vec<String> {
        let out = rk(args, ws.path());
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "{stdout}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let mut names: Vec<String> = stdout
            .lines()
            .filter_map(|line| {
                let (_, name) = line.trim().strip_prefix("PASS [")?.split_once("] ")?;
                Some(name.to_string())
            })
            .collect();
        names.sort();
        names
    };
    assert_eq!(ran(&["test", "T_ADD"]), ["t_add"]);
    assert_eq!(ran(&["test", "ns"]), ["Ns.t_add"]);
    let out = rk(&["test", "t_ad"], ws.path());
    assert!(!out.status.success(), "a part of a name selects nothing");
}
