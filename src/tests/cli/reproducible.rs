// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! A build is the same bytes from any folder and on any machine: its line
//! table names the workspace's files relative to the workspace folder, and
//! a library's code, wherever the library is, keeps its name and nothing
//! more.
//!
//! CI compares the hosts: with `RK_REPRODUCIBLE_OUT` set, each test writes
//! what it built into that folder, and the `reproducible` job of ci.yml
//! compares the folders of Linux, macOS and Windows byte for byte.

use std::path::Path;

use debug_format::DebugInfo;

/// The folder each test writes what it built into, when set and not empty.
const OUT_ENV: &str = "RK_REPRODUCIBLE_OUT";

/// Writes `bytes` as `name` into the folder [`OUT_ENV`] names, if any.
fn keep(name: &str, bytes: &[u8]) {
    let Some(dir) = std::env::var_os(OUT_ENV).filter(|dir| !dir.is_empty()) else {
        return;
    };
    let dir = Path::new(&dir);
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(name), bytes).unwrap();
}

const MAIN: &str = r#"
PROGRAM Main
VAR p : Pump; END_VAR
    p(run := TRUE);
END_PROGRAM

CONFIGURATION Cfg
    RESOURCE Res ON PLC
        TASK Fast(INTERVAL := T#10ms, PRIORITY := 1);
        PROGRAM M WITH Fast : Main;
    END_RESOURCE
END_CONFIGURATION
"#;

const AXIS: &str = r#"
FUNCTION_BLOCK Pump
VAR_INPUT run : BOOL; END_VAR
VAR t : Std.Timers.TON; count : INT; END_VAR
    t(IN := run, PT := T#100ms);
    IF t.Q THEN
        count := count + 1;
    END_IF
END_FUNCTION_BLOCK
"#;

/// The component `rk compile` writes for the workspace at `ws`, whose
/// standard library is the folder `std`, which its `.env` names.
fn built(ws: &Path, std: &Path) -> Vec<u8> {
    for (path, text) in [
        (
            "config.toml",
            "[project]\nname = \"plant\"\nversion = \"0.1\"\n",
        ),
        ("src/main.st", MAIN),
        ("src/motors/axis.st", AXIS),
    ] {
        let path = ws.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    std::fs::write(
        ws.join(".env"),
        format!("RK_STDLIB_PATH=\"{}\"\n", std.display()),
    )
    .unwrap();
    let out = ws.join("out").join("plant.wasm");
    rk::run(
        ws,
        false,
        rk::cli::OutputFormat::Concise,
        rk::cli::Command::Compile {
            output: Some(out.clone()),
            watch: false,
        },
    )
    .expect("it builds");
    std::fs::read(out).unwrap()
}

/// The core module `component` wraps: the one that exports its memory.
fn core_module(component: &[u8]) -> &[u8] {
    let exports_memory = |module: &[u8]| {
        wasmparser::Parser::new(0)
            .parse_all(module)
            .any(|payload| match payload {
                Ok(wasmparser::Payload::ExportSection(exports)) => exports
                    .into_iter()
                    .flatten()
                    .any(|export| export.name == "memory"),
                _ => false,
            })
    };
    wasmparser::Parser::new(0)
        .parse_all(component)
        .find_map(|payload| match payload {
            Ok(wasmparser::Payload::ModuleSection {
                unchecked_range, ..
            }) => Some(&component[unchecked_range]).filter(|module| exports_memory(module)),
            _ => None,
        })
        .expect("the component wraps rk's module")
}

/// One workspace built in two folders, each with the standard library in a
/// folder of its own, as on two machines, gives the same bytes. The line
/// table names the workspace's two files from its folder, with `/` on every
/// system. The library's code the program calls is compiled in, named, and
/// described no further: no line table, no locals.
#[test]
fn a_build_is_the_same_from_any_folder() {
    super::unset_stdlib();
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let a = std::fs::canonicalize(a.path()).unwrap();
    let b = std::fs::canonicalize(b.path()).unwrap();
    let a_std = db::stdlib::install(&a.join("cache")).unwrap();
    let b_std = db::stdlib::install(&b.join("other").join("cache")).unwrap();

    let first = built(&a.join("plant"), &a_std);
    let second = built(&b.join("somewhere").join("else").join("plant"), &b_std);
    let differ = first.iter().zip(&second).position(|(x, y)| x != y);
    assert!(
        first == second,
        "{} bytes and {} bytes, first differing at {differ:?}",
        first.len(),
        second.len()
    );
    keep("plant.wasm", &first);

    let info = DebugInfo::from_wasm(core_module(&first));
    let mut files = info.source_files().to_vec();
    files.sort();
    assert_eq!(files, ["src/main.st", "src/motors/axis.st"]);

    let named: Vec<(u32, &str)> = (0..10_000)
        .filter_map(|index| Some((index, info.function_name(index)?)))
        .collect();
    let timers: Vec<u32> = named
        .iter()
        .filter(|(_, name)| name.starts_with("Std.Timers."))
        .map(|(index, _)| *index)
        .collect();
    assert!(!timers.is_empty(), "no timer is compiled in: {named:?}");
    for index in timers {
        assert!(
            info.frame_locals(index).is_none(),
            "{:?} has locals",
            info.function_name(index)
        );
    }
    let pump = named
        .iter()
        .find(|(_, name)| name.starts_with("Pump"))
        .map(|(index, _)| *index)
        .expect("Pump's body is compiled in");
    assert!(info.frame_locals(pump).is_some(), "Pump has no locals");
}

/// Std's own test build, as `rk test` makes it in Std's folder: every Std
/// function the tests reach, with its line table, and every builtin. It
/// names its files relative to that folder, with `/` between folders, and
/// holds neither the folder nor a URL.
#[test]
fn std_s_test_build_names_no_folder() {
    super::unset_stdlib();
    let given = Path::new(env!("CARGO_MANIFEST_DIR")).join("stdlib");
    let stdlib = std::fs::canonicalize(&given).unwrap();
    let db = rk::workspace::init_db(&stdlib, false, true).expect("Std's workspace opens");
    let (core, mir) =
        rk::compiler::build_test_core(&db, &stdlib, false, rk::cli::OutputFormat::Concise)
            .expect("Std's tests build");
    let project = db::config_file::get_config(&db).project.name.clone();
    let interfaces = rk::component::interfaces(&db, &mir).unwrap();
    let component = rk::component::wrap(&core, &project, &interfaces)
        .unwrap()
        .bytes;

    let holds = |text: &str| {
        component
            .windows(text.len())
            .any(|window| window == text.as_bytes())
    };
    for folder in [&given, &stdlib] {
        let folder = folder.to_string_lossy();
        assert!(!holds(&folder), "the component holds `{folder}`");
    }
    assert!(!holds("file:"), "the component holds a URL");

    let info = DebugInfo::from_wasm(core_module(&component));
    let files = info.source_files();
    assert!(
        files.iter().any(|file| file.contains('/')),
        "no file in a folder of Std's: {files:?}"
    );
    for file in files {
        assert!(
            !file.starts_with('/') && !file.contains(['\\', ':']),
            "`{file}` is not named from Std's folder"
        );
    }
    keep("Std.wasm", &component);
}
