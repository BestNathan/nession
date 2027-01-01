import assert from "node:assert/strict";
import { test } from "node:test";
import { build } from "esbuild";

const bundled = await build({
  entryPoints: ["src/commands.ts"],
  bundle: true,
  format: "esm",
  write: false,
  target: "node20",
  loader: { ".txt": "text" },
});
const code = bundled.outputFiles[0].text;
const mod = await import(`data:text/javascript;base64,${Buffer.from(code).toString("base64")}`);
const { buildKeyEventSpec } = mod;

test("buildKeyEventSpec handles printable ASCII, navigation keys, and editing shortcuts", () => {
  const a = buildKeyEventSpec("a", 0);
  assert.equal(a.code, "KeyA");
  assert.equal(a.windowsVirtualKeyCode, 65);
  assert.equal(a.text, "a");
  assert.deepEqual(a.commands, []);

  const shiftA = buildKeyEventSpec("a", 8);
  assert.equal(shiftA.key, "A");
  assert.equal(shiftA.code, "KeyA");
  assert.equal(shiftA.windowsVirtualKeyCode, 65);
  assert.equal(shiftA.text, "A");

  const digit = buildKeyEventSpec("7", 0);
  assert.equal(digit.code, "Digit7");
  assert.equal(digit.windowsVirtualKeyCode, 55);
  assert.equal(digit.text, "7");

  const punct = buildKeyEventSpec("-", 0);
  assert.equal(punct.code, "Minus");
  assert.equal(punct.windowsVirtualKeyCode, 189);
  assert.equal(punct.text, "-");

  const shifted = buildKeyEventSpec("@", 0);
  assert.equal(shifted.code, "Digit2");
  assert.equal(shifted.windowsVirtualKeyCode, 50);
  assert.equal(shifted.text, "@");

  for (const [k, vk] of [
    ["Home", 36],
    ["End", 35],
    ["PageUp", 33],
    ["PageDown", 34],
    ["Delete", 46],
    ["Insert", 45],
  ]) {
    const spec = buildKeyEventSpec(k, 0);
    assert.equal(spec.code, k);
    assert.equal(spec.windowsVirtualKeyCode, vk);
    assert.equal(spec.text, undefined);
  }

  const metaA = buildKeyEventSpec("a", 4);
  assert.equal(metaA.code, "KeyA");
  assert.equal(metaA.windowsVirtualKeyCode, 65);
  assert.equal(metaA.text, undefined);
  assert.deepEqual(metaA.commands, ["selectAll"]);

  const ctrlA = buildKeyEventSpec("a", 2);
  assert.equal(ctrlA.text, undefined);
  assert.deepEqual(ctrlA.commands, ["selectAll"]);

  const metaBs = buildKeyEventSpec("Backspace", 4);
  assert.equal(metaBs.windowsVirtualKeyCode, 8);
  assert.deepEqual(metaBs.commands, ["deleteToBeginningOfLine"]);

  const ctrlBs = buildKeyEventSpec("Backspace", 2);
  assert.deepEqual(ctrlBs.commands, ["deleteWordBackward"]);

  const altLeft = buildKeyEventSpec("ArrowLeft", 1);
  assert.deepEqual(altLeft.commands, ["moveWordBackward"]);

  const shiftZ = buildKeyEventSpec("z", 4 | 8);
  assert.equal(shiftZ.text, undefined);
  assert.deepEqual(shiftZ.commands, ["redo"]);
});
