// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use rk::cli::Args;

use clap::Parser;

/// The VSCode extension's command lines must parse. Read from the
/// extension's source rather than restated, so a change to the argv in
/// TypeScript is checked here.
#[test]
fn the_vscode_extension_invokes_a_cli_that_exists() {
    let source: String = ["extension.ts", "commands.ts"]
        .map(|file| {
            std::fs::read_to_string(format!(
                "{}/vscode/client/src/{file}",
                env!("CARGO_MANIFEST_DIR")
            ))
            .expect("the extension source is part of this repo")
        })
        .concat();

    // `rkCommand(), ["compile", "--workspace", ws]` — the argv arrays
    // handed to ProcessExecution and execFileSync.
    let invocations: Vec<Vec<String>> = source
        .match_indices("rkCommand(), [")
        .map(|(i, m)| {
            let rest = &source[i + m.len()..];
            let end = rest.find(']').expect("an argv array is closed");
            rest[..end]
                .split(',')
                .map(|a| a.trim().trim_matches('"').to_string())
                .filter(|a| !a.is_empty())
                .collect()
        })
        .collect();

    let mine: Vec<&Vec<String>> = invocations
        .iter()
        .filter(|argv| argv.first().map(String::as_str) != Some("debug"))
        .collect();
    assert_eq!(
        mine.len(),
        2,
        "expected the build task and the test task; found {invocations:?}; \
         if the extension gained an invocation, cover it here too"
    );

    for argv in mine {
        // `ws` is the extension's variable for the workspace path, and
        // `testName` the name of the test its lens runs.
        let argv: Vec<String> = std::iter::once("rk".to_string())
            .chain(argv.iter().map(|a| match a.as_str() {
                "ws" => ".".to_string(),
                "testName" => "Plant.test_valve".to_string(),
                _ => a.clone(),
            }))
            .collect();
        Args::try_parse_from(&argv).unwrap_or_else(|e| {
            panic!(
                "the extension runs `{}`, which this CLI rejects:\n{e}",
                argv.join(" ")
            )
        });
    }
}
