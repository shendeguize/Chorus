// Chorus VSCode 薄扩展（ADR-0010）：只做面板与命令，全部状态来自 daemon。
import * as vscode from "vscode";

export function activate(context: vscode.ExtensionContext): void {
  context.subscriptions.push(
    vscode.commands.registerCommand("chorus.openPanel", () => {
      void vscode.window.showInformationMessage("Chorus: 会话面板将在 M5 接入 daemon 协议");
    }),
    vscode.commands.registerCommand("chorus.switchHost", () => {
      void vscode.window.showInformationMessage("Chorus: Host 切换将在 M5 实现");
    }),
  );
}

export function deactivate(): void {}
