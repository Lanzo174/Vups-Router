import assert from "node:assert/strict";
import { test } from "node:test";
import { classifyAmbiguousRequest } from "../src/chat/ambiguity.js";

test("a brand image request without a verb is ambiguous", () => {
  const asked = classifyAmbiguousRequest("I need a ChatGPT image.");
  assert.ok(asked, "the request must stop for clarification");
  assert.equal(asked.kind, "image-target");
  assert.match(asked.question, /ChatGPT/);
  assert.deepEqual(asked.options, [
    "Find an existing image in ChatGPT",
    "Generate a new AI image",
    "Screenshot the ChatGPT window"
  ]);
});

test("clear image requests are never ambiguous", () => {
  for (const text of [
    "Take a screenshot of the ChatGPT window.",
    "Generate a ChatGPT-style image of a robot.",
    "Find me an image of a Lamborghini.",
    "Search images of Virat Kohli.",
    "Show me a picture of a mountain.",
    "Give me an image of a dog.",
    "Give me an image of Dog",
    "Give me an image of a ChatGPT screenshot",
    "Open Chrome and search OpenRouter.",
    "Save it in my workspace folder.",
    "Create a folder and move a file into it."
  ]) {
    assert.equal(classifyAmbiguousRequest(text), null, text);
  }
});

test("deictic requests need a target from the conversation", () => {
  assert.equal(classifyAmbiguousRequest("Open that.")?.kind, "missing-target");
  assert.equal(
    classifyAmbiguousRequest("Open that.", {
      history: [{ role: "assistant", content: "I opened Notepad for you." }]
    }),
    null,
    "a target already in the conversation resolves the reference"
  );
});

test("save without a destination asks only when no workspace can default", () => {
  assert.equal(classifyAmbiguousRequest("Save it.")?.kind, "missing-destination");
  assert.equal(classifyAmbiguousRequest("Save it.", { hasWorkspace: true }), null);
  assert.equal(
    classifyAmbiguousRequest("Save it.", {
      history: [{ role: "user", content: "The file is C:\\work\\notes.txt" }]
    }),
    null
  );
});
