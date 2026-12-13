import assert from "node:assert/strict";
import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { after, before, test } from "node:test";
import { JSDOM } from "jsdom";
import { transformWithEsbuild } from "vite";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const srcDir = path.join(root, "src");
const outDir = path.join(root, "test", ".compiled-hitl");

async function compileAll() {
  rmSync(outDir, { recursive: true, force: true });
  mkdirSync(outDir, { recursive: true });
  const from = path.join(srcDir, "components/HitlQuestionBox.jsx");
  const { code } = await transformWithEsbuild(readFileSync(from, "utf8"), from, {
    loader: "jsx",
    jsx: "automatic"
  });
  const rewritten = code.replace(/import "\.\/HitlQuestionBox\.css";/g, 'import "./hitlCss.mjs";');
  writeFileSync(path.join(outDir, "hitlCss.mjs"), "export default {};\n");
  writeFileSync(path.join(outDir, "HitlQuestionBox.mjs"), rewritten);
}

let React;
let ReactDOMClient;
let HitlQuestionBox;

before(async () => {
  const jd = new JSDOM("<!doctype html><html><body><div id=root></div></body></html>", {
    url: "http://localhost/"
  });
  globalThis.window = jd.window;
  globalThis.document = jd.window.document;
  globalThis.HTMLElement = jd.window.HTMLElement;
  globalThis.HTMLCanvasElement = jd.window.HTMLCanvasElement;
  globalThis.Event = jd.window.Event;
  globalThis.MouseEvent = jd.window.MouseEvent;
  globalThis.KeyboardEvent = jd.window.KeyboardEvent;
  globalThis.requestAnimationFrame = cb => setTimeout(() => cb(Date.now()), 16);
  globalThis.cancelAnimationFrame = id => clearTimeout(id);
  jd.window.requestAnimationFrame = globalThis.requestAnimationFrame;
  jd.window.cancelAnimationFrame = globalThis.cancelAnimationFrame;
  jd.window.matchMedia = query => ({
    matches: false,
    media: query,
    addEventListener() {},
    removeEventListener() {}
  });
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  await compileAll();
  React = await import("react");
  ReactDOMClient = await import("react-dom/client");
  HitlQuestionBox = (await import(pathToFileURL(path.join(outDir, "HitlQuestionBox.mjs")).href)).default;
});

after(() => {
  rmSync(outDir, { recursive: true, force: true });
});

const QUESTIONS = [{
  question: "Which window should I open?",
  options: [
    { label: "File Explorer", recommended: true },
    { label: "Chrome", description: "The browser" },
    { label: "Terminal" }
  ]
}];

async function render(element) {
  const container = document.getElementById("root");
  container.innerHTML = "";
  const client = ReactDOMClient.createRoot(container);
  await React.act(async () => {
    client.render(element);
  });
  return { container, client };
}

const checkedStates = container =>
  [...container.querySelectorAll(".vr-hitl-option")].map(o => o.getAttribute("aria-checked"));

test("selection persists across re-renders and mouse movement", async () => {
  const { container, client } = await render(
    React.createElement(HitlQuestionBox, { questions: QUESTIONS, onSubmitAll: () => {}, onSkipAll: () => {} })
  );
  const rows = [...container.querySelectorAll(".vr-hitl-option")];
  assert.equal(rows.length, 3);
  assert.ok(rows[0].querySelector('input[type="checkbox"]'), "checkbox rendered per option");
  assert.deepEqual(checkedStates(container), ["false", "false", "false"]);

  await React.act(async () => { rows[0].dispatchEvent(new window.MouseEvent("click", { bubbles: true })); });
  assert.deepEqual(checkedStates(container), ["true", "false", "false"]);

  // Re-render with a fresh questions array identity (same content) — the
  // selection must survive: identity-based resets wiped it before.
  const freshCopy = QUESTIONS.map(q => ({ ...q, options: q.options.map(o => ({ ...o })) }));
  await React.act(async () => {
    client.render(React.createElement(HitlQuestionBox, { questions: freshCopy, onSubmitAll: () => {}, onSkipAll: () => {} }));
  });
  assert.deepEqual(checkedStates(container), ["true", "false", "false"], "selection survives parent re-render");

  // Hovering other rows must not move the selection.
  const current = [...container.querySelectorAll(".vr-hitl-option")];
  await React.act(async () => {
    current[1].dispatchEvent(new window.MouseEvent("mouseover", { bubbles: true }));
    current[2].dispatchEvent(new window.MouseEvent("mouseenter", { bubbles: true }));
    current[1].dispatchEvent(new window.MouseEvent("mouseleave", { bubbles: true }));
  });
  assert.deepEqual(checkedStates(container), ["true", "false", "false"], "hover does not change selection");

  // Selecting another option moves it; checkbox follows state.
  await React.act(async () => { current[2].dispatchEvent(new window.MouseEvent("click", { bubbles: true })); });
  assert.deepEqual(checkedStates(container), ["false", "false", "true"]);
  assert.equal(current[2].querySelector('input[type="checkbox"]').checked, true);
  await React.act(async () => client.unmount());
});

test("custom answer typing does not clear the selected option", async () => {
  const { container, client } = await render(
    React.createElement(HitlQuestionBox, { questions: QUESTIONS, onSubmitAll: () => {}, onSkipAll: () => {} })
  );
  const rows = [...container.querySelectorAll(".vr-hitl-option")];
  await React.act(async () => { rows[1].dispatchEvent(new window.MouseEvent("click", { bubbles: true })); });
  const input = container.querySelector(".vr-hitl-custom-input");
  await React.act(async () => {
    input.focus();
    const setter = Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, "value").set;
    setter.call(input, "my own choice");
    input.dispatchEvent(new window.Event("input", { bubbles: true }));
  });
  assert.deepEqual(checkedStates(container), ["false", "true", "false"], "typing keeps the selected option");
  await React.act(async () => client.unmount());
});

test("compact structure: numbered checkbox rows, custom row, Dismiss/Submit footer", async () => {
  const { container, client } = await render(
    React.createElement(HitlQuestionBox, { questions: QUESTIONS, onSubmitAll: () => {}, onSkipAll: () => {} })
  );
  const text = container.textContent.replace(/\s+/g, " ");
  assert.ok(text.includes("Which window should I open?"));
  assert.ok(text.includes("Recommended"));
  assert.ok(text.includes("4. Your answer"), "custom answer numbered after options");
  assert.ok(text.includes("Dismiss"));
  assert.ok(text.includes("Submit"));
  assert.ok(!text.includes("Skip"), "no Skip button in the compact footer");
  const css = readFileSync(path.join(srcDir, "components/HitlQuestionBox.css"), "utf8");
  assert.ok(!/\.vr-hitl-option\s*\{[^}]*border:\s*1px/.test(css), "option rows have no bordered card styling");
  await React.act(async () => client.unmount());
});
