import { commands, window, workspace, Disposable, Position, Selection, Uri, Task, TaskScope, TaskRevealKind, TaskPanelKind, ProcessExecution, tasks } from "vscode";
import type { LanguageClient } from "vscode-languageclient/node";
import { rkCommand } from "./rk";

export function registerCommands(
    restartServer: () => Promise<void>,
    stopServer: () => Promise<void>,
    showStatusMenu: () => Promise<void>,
    languageClient: () => LanguageClient,
) {
    const disposables: Disposable[] = [];

    disposables.push(
        commands.registerCommand("rk.showImplementations", async (uri?: string, range?: any) => {
            try {
                if (!uri || !range) {
                    return await commands.executeCommand("editor.action.goToImplementation");
                }
                const document = await workspace.openTextDocument(Uri.parse(uri));
                const editor = await window.showTextDocument(document);
                const position = new Position(range.line, range.character);
                editor.selection = new Selection(position, position);
                return await commands.executeCommand("editor.action.goToImplementation");
            } catch (error) {
                window.showErrorMessage(`Failed to show implementations: ${error}`);
                return null;
            }
        })
    );

    disposables.push(
        commands.registerCommand("rk.runTest", async (uri?: string, testName?: string) => {
            if (!uri || !testName) {
                window.showWarningMessage("No test to run");
                return;
            }

            const workspaceFolder = workspace.workspaceFolders?.[0]?.uri.fsPath;
            if (!workspaceFolder) {
                window.showErrorMessage("No workspace folder found");
                return;
            }

            const bareName = testName.includes(".") ? testName.split(".").pop()! : testName;

            const task = new Task(
                { type: "rk-test", testName },
                TaskScope.Workspace,
                bareName,
                "rk",
                // The same `rk` everything else in the extension uses; a
                // hardcoded one here would run a different build's tests.
                // The name is matched whole, so this runs the lens's test
                // alone. No shell, so an overload's `$` stays as it is
                // (`check$:INT`).
                new ProcessExecution(rkCommand(), ["test", testName], { cwd: workspaceFolder }),
            );
            task.presentationOptions = { reveal: TaskRevealKind.Always, panel: TaskPanelKind.Dedicated };
            await tasks.executeTask(task);
        })
    );

    // `rk/tests`, for an editor built on the extension API: the tests `rk
    // test` runs, of the document at `uri` (a string or a Uri) or, with none,
    // of the whole workspace, as the language server answers them
    // (docs/language-server.md). A client that is not running rejects.
    disposables.push(
        commands.registerCommand("rk.tests", async (uri?: string | Uri) => {
            const client = languageClient();
            const params = uri
                ? {
                    textDocument: {
                        uri: client.code2ProtocolConverter.asUri(
                            typeof uri === "string" ? Uri.parse(uri) : uri,
                        ),
                    },
                }
                : {};
            return client.sendRequest("rk/tests", params);
        })
    );

    disposables.push(
        commands.registerCommand("rk.restartServer", restartServer)
    );

    disposables.push(
        commands.registerCommand("rk.stopServer", stopServer)
    );

    disposables.push(
        commands.registerCommand("rk.showStatusMenu", showStatusMenu)
    );

    return Disposable.from(...disposables);
}
