import assert from "node:assert/strict";
import { test } from "node:test";
import { classifyImageRequest } from "../src/chat/searchIntent.js";

test("explicit generation phrasing routes to generation", () => {
  const generated = classifyImageRequest("Generate a futuristic sports car image.");
  assert.equal(generated?.kind, "generate");
  assert.match(generated.prompt, /futuristic sports car/);
  assert.equal(classifyImageRequest("Create an anime character illustration.")?.kind, "generate");
  assert.equal(classifyImageRequest("Draw a mountain at sunset.")?.kind, "generate");
});

test("explicit find/search phrasing routes to image search with the subject kept", () => {
  const found = classifyImageRequest("Find me an image of a Lamborghini.");
  assert.equal(found?.kind, "search");
  assert.match(found.query, /Lamborghini/);
  assert.match(classifyImageRequest("Search images of Virat Kohli.")?.query || "", /Virat Kohli/);
  assert.match(classifyImageRequest("Show me a picture of a mountain.")?.query || "", /mountain/);
  assert.equal(classifyImageRequest("Give me an image of a dog.")?.kind, "search");
  assert.match(classifyImageRequest("Give me an image of a dog.")?.query || "", /dog/i);
  const jesko = classifyImageRequest("I need 4 images of a Koenigsegg Jesko.");
  assert.equal(jesko?.kind, "search");
  assert.equal(jesko?.limit, 4);
  assert.match(jesko?.query || "", /Koenigsegg Jesko/);
  const aventador = classifyImageRequest("Find 6 pictures of red Lamborghini Aventador.");
  assert.equal(aventador?.limit, 6);
  assert.match(aventador?.query || "", /red Lamborghini Aventador/);
  const capped = classifyImageRequest("Find 50 pictures of Lamborghini.");
  assert.equal(capped?.limit, 20, "the per-search maximum is 20");
  assert.equal(capped?.requestedQuantity, 50, "the original request survives for honest reporting");
  const needy = classifyImageRequest("i need 4 image of jesko car");
  assert.equal(needy?.kind, "search");
  assert.equal(needy?.limit, 4);
  assert.match(needy?.query || "", /jesko car/i);
});

test("screenshots and ordinary requests are not image search/generation", () => {
  for (const text of [
    "Take a screenshot of the Chrome window.",
    "Open Chrome and search OpenRouter.",
    "Create a folder in my workspace.",
    "Find my notes file."
  ]) {
    assert.equal(classifyImageRequest(text), null, text);
  }
});
