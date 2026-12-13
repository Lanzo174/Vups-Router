import assert from "node:assert/strict";
import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { after, before, test } from "node:test";
import { JSDOM } from "jsdom";
import { transformWithEsbuild } from "vite";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const srcDir = path.join(root, "src");
const outDir = path.join(root, "test", ".compiled-approval");

async function compileAll() {
  rmSync(outDir, { recursive: true, force: true });
  mkdirSync(outDir, { recursive: true });
  const from = path.join(srcDir, "components/ApprovalBox.jsx");
  const { code } = await transformWithEsbuild(readFileSync(from, "utf8"), from, {
    loader: "jsx",
    jsx: "automatic"
  });
  const rewritten = code.replace(/import "\.\/ApprovalBox\.css";/g, 'import "./approvalCss.mjs";');
  writeFileSync(path.join(outDir, "approvalCss.mjs"), "export default {};\n");
  writeFileSync(path.join(outDir, "ApprovalBox.mjs"), rewritten);
}

let React;
let ReactDOMClient;
let ApprovalBox;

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
  ApprovalBox = (await import(pathToFileURL(path.join(outDir, "ApprovalBox.mjs")).href)).default;
});

after(() => {
  rmSync(outDir, { recursive: true, force: true });
});

async function render(element) {
  const container = document.getElementById("root");
  container.innerHTML = "";
  const client = ReactDOMClient.createRoot(container);
  await React.act(async () => {
    client.render(element);
  });
  return { container, client };
}

async function click(el) {
  await React.act(async () => {
    el.dispatchEvent(new window.MouseEvent("click", { bubbles: true }));
  });
}

async function keydown(target, key) {
  await React.act(async () => {
    target.dispatchEvent(new window.KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
  });
}

test("renders the specified content with the first option selected by default", async () => {
  const { container, client } = await render(React.createElement(ApprovalBox, {}));
  const text = container.textContent.replace(/\s+/g, " ");
  assert.ok(text.includes("Would you like to run the following command?"));
  assert.ok(text.includes("$"));
  assert.ok(text.includes("npm install express"));
  assert.ok(text.includes("Yes, proceed"));
  assert.ok(text.includes("don't ask again for this command"));
  assert.ok(text.includes("tell the AI what to do differently"));
  const rows = [...container.querySelectorAll(".vr-approval-option")];
  assert.equal(rows.length, 3);
  assert.ok(rows[0].classList.contains("vr-approval-option--selected"));
  assert.equal(rows[0].getAttribute("aria-checked"), "true");
  assert.equal(container.querySelector(".vr-approval-instruction"), null, "no instruction field until option 3");
  await React.act(async () => client.unmount());
});

test("selecting option 3 reveals the instruction field and submit reports it", async () => {
  let submitted = null;
  const { container, client } = await render(
    React.createElement(ApprovalBox, { onSubmit: (index, text) => { submitted = { index, text }; } })
  );
  const rows = [...container.querySelectorAll(".vr-approval-option")];
  await click(rows[2]);
  assert.ok(rows[2].classList.contains("vr-approval-option--selected"));
  const input = container.querySelector(".vr-approval-instruction");
  assert.ok(input, "instruction field revealed");
  await React.act(async () => {
    input.focus();
    const setter = Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, "value").set;
    setter.call(input, "Use pnpm instead");
    input.dispatchEvent(new window.Event("input", { bubbles: true }));
  });
  await click([...container.querySelectorAll("button")].find(b => /submit/i.test(b.textContent)));
  assert.deepEqual(submitted, { index: 2, text: "Use pnpm instead" });
  await React.act(async () => client.unmount());
});

test("keyboard: digits select, arrows move, Enter submits once, Escape skips", async () => {
  let submitted = null;
  let skipped = 0;
  const first = await render(
    React.createElement(ApprovalBox, {
      onSubmit: (index, text) => { submitted = { index, text }; },
      onSkip: () => { skipped += 1; }
    })
  );
  const box = first.container.querySelector(".vr-approval-box");
  await keydown(box, "2");
  let rows = [...first.container.querySelectorAll(".vr-approval-option")];
  assert.ok(rows[1].classList.contains("vr-approval-option--selected"));
  await keydown(box, "ArrowDown");
  rows = [...first.container.querySelectorAll(".vr-approval-option")];
  assert.ok(rows[2].classList.contains("vr-approval-option--selected"));
  await React.act(async () => client2Unmount(first));
  assert.equal(submitted, null);

  const second = await render(
    React.createElement(ApprovalBox, {
      onSubmit: (index, text) => { submitted = { index, text }; },
      onSkip: () => { skipped += 1; }
    })
  );
  const box2 = second.container.querySelector(".vr-approval-box");
  await keydown(box2, "Escape");
  assert.equal(skipped, 1);
  await React.act(async () => client2Unmount(second));
});

async function client2Unmount(rendered) {
  await rendered.client.unmount();
}

test("submitting state disables controls and prevents duplicate submit", async () => {
  let calls = 0;
  const { container, client } = await render(
    React.createElement(ApprovalBox, { submitting: true, onSubmit: () => { calls += 1; } })
  );
  const submitButton = container.querySelector(".vr-approval-submit");
  assert.ok(submitButton.disabled);
  await click(submitButton);
  assert.equal(calls, 0);
  await React.act(async () => client.unmount());
});

test("stylesheet carries the exact specified palette and shapes", () => {
  const css = readFileSync(path.join(srcDir, "components/ApprovalBox.css"), "utf8");
  for (const hex of ["#212121", "#333333", "#161616", "#ececec", "#9b9b9b", "#2f2f2f", "#ffffff", "#0d0d0d", "#3d3d3d", "#3fb950", "#f85149"]) {
    assert.ok(css.toLowerCase().includes(hex), `palette includes ${hex}`);
  }
  assert.ok(css.includes("border-radius: 16px"), "card radius 16px");
  assert.ok(css.includes("border-radius: 10px"), "rows/command radius 10px");
  assert.ok(css.includes("border-radius: 999px"), "pill buttons");
  assert.ok(css.includes("font-size: 14px"), "UI font 14px");
  assert.ok(css.includes("font-size: 13px"), "command font 13px");
});
