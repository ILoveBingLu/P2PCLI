import assert from "node:assert/strict";
import { test } from "node:test";
import { emptyShellPrompt, isRightPromptOnly, isTerminalProtocolReply, promptGuard } from "../app/src/lib/launcherPrompt.ts";

test("recognizes empty macOS, PowerShell, venv and cmd prompts", () => {
  for (const line of [
    "PS C:\\work> ",
    "(base) PS C:\\Users\\foo> ",
    "(.venv) PS D:\\work> ",
    "C:\\work>",
    "(base) C:\\work> ",
    "me@mac project % ",
    "[me@host dir]$ ",
    "me@host ~/src>",
    "(venv) ~/proj % ",
    "(venv) $ ",
    "sh-3.2$",
    "sh-3.2$ ",
    "bash-5.2$ ",
    "P2PCLI ❯ ",
    "C:\\work ❯ ",
    "me@mac 项目 % ",
    "❯ ",
    "$ ",
  ]) {
    assert.equal(emptyShellPrompt(line), true, line);
  }
});

test("does not mistake drafts, continuation or application input for an empty shell", () => {
  for (const line of ["", "> ", ">> ", "(base) > ", "PS C:\\work> claude", "me@mac project % echo $", "Password:", "Do you agree?", "❯ draft", "❯ echo ❯", "1:\\work>"]) {
    assert.equal(emptyShellPrompt(line), false, line);
  }
});

test("allows right-aligned RPROMPT text while rejecting drafts near cursor", () => {
  assert.equal(isRightPromptOnly(""), true);
  assert.equal(isRightPromptOnly("    "), true);
  assert.equal(isRightPromptOnly("                      git:main 12:30"), true);
  assert.equal(isRightPromptOnly("draft"), false);
  assert.equal(isRightPromptOnly(" draft"), false);
  assert.equal(isRightPromptOnly("   ls"), false);
});

test("identifies terminal protocol replies so they never trip promptGuard", () => {
  for (const seq of [
    "\x1b[1;1R",
    "\x1b[?24;80R",
    "\x1b[0n",
    "\x1b[?1;2c",
    "\x1b[>0;276;0c",
    "\x1b[?2004;2$y",
    "\x1b[8;24;80t",
    "\x1b]11;rgb:1e1e/1e1e/1e1e\x07",
    "\x1b]10;rgb:ffff/ffff/ffff\x1b\\",
    "\x1bP>|tmux 3.4\x1b\\",
    "\x1b[I",
    "\x1b[O",
    "\x1b[1;1R\x1b[?1;2c",
  ]) {
    assert.equal(isTerminalProtocolReply(seq), true, JSON.stringify(seq));
  }
  for (const input of ["", "a", "\r", "\x1b", "\x1b[A", "\x1bOR", "\x1b[1;1Ra", "claude\r"]) {
    assert.equal(isTerminalProtocolReply(input), false, JSON.stringify(input));
  }
});

test("local input blocks stale terminal output until a changed empty prompt arrives", () => {
  const guard = promptGuard();
  assert.equal(guard.ready("row1:empty", true), true);
  guard.input("row1:empty");
  assert.equal(guard.ready("row1:empty", true), false);
  assert.equal(guard.ready("row1:empty", true), false);
  assert.equal(guard.ready("row1:draft", false), false);
  assert.equal(guard.ready("row2:empty", true), true);
});

test("a second keystroke blocks the latest screen too", () => {
  const guard = promptGuard();
  guard.input("row1:empty");
  assert.equal(guard.ready("row1:draft", false), false);
  guard.input("row1:draft");
  assert.equal(guard.ready("row1:draft", true), false);
  assert.equal(guard.ready("row2:empty", true), true);
});
