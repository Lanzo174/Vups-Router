/* Whether a chat request may reach a native tool at all.

   The model decides *which* tool to call; this module decides whether a tool may
   be called for this request. It is deterministic and pure so the same sentence
   always produces the same decision with no model, no DOM and no filesystem, and
   so the rule can be tested directly instead of through a whole agent run.

   Three intents:
   - "none"    nothing was asked of the machine: no tool at all runs.
   - "inspect" the request only asks about something: reading is allowed, but
               nothing may be started and nothing may be changed.
   - "action"  the request asks for work: every tool the app offers is allowed.
*/

import { extractFolderPath } from "../desktop/workspaceRequest.js";

/** Tools that start a program or change what is on disk or on screen. */
export const EXECUTION_TOOLS = Object.freeze([
  "open_terminal",
  "run_command",
  "start_command",
  "stop_command",
  "launch_app",
  "close_app",
  "write_file",
  "append_file",
  "edit_file",
  "delete_path",
  "create_directory",
  // Computer use input acts on the desktop; observation tools
  // (capture_screen, list_open_windows, inspect_*, get_active_window,
  // get_application_status) remain eligible for inspect intent.
  "mouse_click",
  "mouse_double_click",
  "mouse_move",
  "mouse_drag",
  "mouse_scroll",
  "keyboard_type",
  "keyboard_press",
  "keyboard_hotkey",
  "keyboard_shortcuts",
  "focus_window",
  "minimize_window",
  "maximize_window",
  "restore_window",
  "close_window",
  "launch_application",
  "open_application",
  "switch_application",
  "clipboard_read",
  "clipboard_write",
  "mouse_down",
  "mouse_up",
  "keyboard_down",
  "keyboard_up",
  "ui_automation_invoke",
  "ui_automation_set_text",
  // Generation spends a configured provider and creates an artifact; it is
  // never part of an inspect-only turn. ask_user, web_search and
  // search_images stay observation-eligible (public, read-only).
  "generate_image"
]);

const EXECUTION_TOOL_SET = new Set(EXECUTION_TOOLS);

// Chit-chat and acknowledgements. `hi+` covers "hi", "hii", "heyyy"; the whole
// string must be the greeting, so "hi, open notepad" is not small talk.
const SMALL_TALK =
  /^(?:(?:hi+|hey+|helo+|hello+|yo+)(?:\s+(?:there|all|everyone|guys))?|how\s+are\s+(?:you|things|it\s+going)|hola|ola|howdy|sup|good\s+(?:morning|afternoon|evening|night)|gm|gn|thanks?|thank\s+you|thx|ty|ok(?:ay)?|sure|yeah|yep|nope|yes|no|bye+|goodbye|later|test(?:ing)?|ping|who\s+are\s+you|what\s+can\s+you\s+do|help|please|go\s+ahead|appreciate\s+it)\b[\s!.?,]*$/i;

// The whole message is only a greeting. Such turns answer the greeting
// itself; prior conversation is not context for them (mirrors the backend).
const GREETING_ONLY =
  /^(?:(?:hi+|hey+|helo+|hello+|yo+)(?:\s+(?:there|all|everyone|guys))?|hola|ola|howdy|sup|good\s+(?:morning|afternoon|evening|night)|gm|gn|bye+|goodbye)\b[\s!.?,]*$/i;

export function isGreetingOnlyRequest(text) {
  const request = String(text || "").trim();
  return request.length > 0 && GREETING_ONLY.test(request);
}

// A question or an explanation. These are answered with words; they are not a
// instruction to touch the machine.
const QUESTION_OR_EXPLANATION =
  /^(?:what|why|when|where|which|who|whose|whom|explain|define|describe|compare|contrast|analy[sz]e|discuss|summari[sz]e|calculate|solve|meaning\s+of|difference\s+between|trade[- ]offs?|is\s+it\s+possible|help\s+me\s+(?:understand|explain|figure\s+out|grasp|know)|tell\s+me\s+(?:about|what|how|why|whether|if)|walk\s+me\s+through|show\s+me\s+(?:how|why|what)|how\s+(?:do|does|did|can|should|would|is|are|to)|can\s+you\s+(?:explain|describe|define|tell|walk|show|help|clarify)|could\s+you\s+(?:explain|describe|tell|show))\b/i;

// Asking for code to read is ordinary coding: the answer belongs in the chat,
// not in a file the user never named.
const CODE_GENERATION =
  /^(?:write|create|make|generate|build|add|implement|program|code|draft|compose|design|give\s+me|show\s+me|come\s+up\s+with)\b/i;

// Something that exists on this PC the request is about. Only a request that
// names one of these — or a path the user typed — may reach the disk at all.
// Code concepts (api, component, styles) are deliberately absent: naming one
// means the answer is code to read, not a file to touch.
const DISK_TARGET =
  /\b(?:files?|folders?|directories|directory|projects?|workspace|repos?|repository|codebase|paths?|drive|disk|documents?|downloads?|desktop)\b/i;

function hasDiskTarget(text) {
  if (extractFolderPath(text)) return true;
  // A named file ("notes.txt", "README.md") is a disk target even without a
  // folder word: generating code *into* it is an action, not chat.
  if (/\b[\w][\w.-]*\.[a-z0-9]{1,12}\b/i.test(text)) return true;
  return DISK_TARGET.test(text);
}

/**
 * Classifies a request. `text` is the message the user actually typed for this
 * turn; an empty request has no intent and nothing may run for it.
 */
export function classifyRequestIntent(text) {
  const request = String(text || "").trim();
  if (!request) return "none";
  if (SMALL_TALK.test(request)) return "none";
  const target = hasDiskTarget(request);
  // Questions about the screen/windows/apps are inspection, same as disk
  // questions (mirrors the backend classifier so both gates agree).
  const screenTarget = /\b(?:screen|windows?|apps?|applications?|installed|running|visible)\b/i.test(request);
  const interrogative =
    QUESTION_OR_EXPLANATION.test(request) ||
    /^(?:is|are|does|do|did)\b/i.test(request);
  if (interrogative) return target || screenTarget ? "inspect" : "none";
  // An imperative screenshot request is desktop work even when it starts with
  // "give me" / "show me", which the code-generation rule would otherwise
  // classify as ordinary chat/code.
  const screenAction =
    /(?:^|[,;]\s*|\bthen\s+|\band\s+|\bplease\s+)(?:give|show|take|capture|grab|get)\s+(?:me\s+)?(?:a\s+|the\s+)?(?:screenshot|screen\s*shot)\b|\b(?:screenshot\s+of|capture\s+(?:the\s+)?(?:screen|window|page)|take\s+(?:a\s+)?picture\s+of\s+(?:the\s+)?(?:screen|window))\b/i.test(request);
  if (screenAction) return "action";
  // Explicit image generation/search is an action request even though it
  // starts with a code-generation verb ("generate…", "show me a picture…").
  const imageAction =
    /\b(?:generate|create|draw|make|design|render|produce)\b[^.]*\b(?:images?|picture|pictures|photo|photos|illustration|artwork)\b/i.test(request) ||
    // A realism demand ("look like a real one", "photorealistic") names a
    // picture without the word "image"; it must keep generate_image eligible
    // instead of classifying as ordinary chat with no tools at all.
    /\b(?:generate|create|draw|make|design|render|produce)\b[^.]*\b(?:photorealistic|realistic|lifelike|look(?:s|ing)?\s+like\s+(?:an?\s+)?real|real\s+one|real[- ]life)\b/i.test(request) ||
    /\b(?:find|search|look\s+for|show\s+me|get\s+me|give\s+me|bring\s+me|need|want)\b[^.]*\b(?:images?|pictures?|photos?)\b/i.test(request);
  if (imageAction) return "action";
  if (CODE_GENERATION.test(request)) return target ? "action" : "none";
  return "action";
}

/** True when some tool may run for this request at all. */
export function requestAllowsTools(text) {
  return classifyRequestIntent(text) !== "none";
}

/** True when this specific tool may run for this request. */
export function toolAllowedForRequest(tool, text) {
  const intent = classifyRequestIntent(text);
  if (intent === "none") return false;
  // Asking the user to resolve an ambiguity is always legitimate once the
  // turn is a real request; it executes nothing on the machine.
  if (tool === "ask_user") return true;
  if (intent === "inspect") return !EXECUTION_TOOL_SET.has(String(tool || ""));
  return true;
}

/** The refusal the model is shown instead of a native call that must not happen. */
export function toolDenial(tool, text) {
  const intent = classifyRequestIntent(text);
  return {
    code: "not_requested",
    message:
      intent === "inspect"
        ? `"${String(tool || "that tool")}" was not run: this message only asks a question, so nothing was started and nothing was changed.`
        : `"${String(tool || "that tool")}" was not run: this message does not ask for any action on this PC. Answer the request in chat instead.`
  };
}

/** Signature of one attempt, used to stop a failed call being made twice. */
export function toolCallSignature(tool, args) {
  let encoded;
  try {
    const keys = args && typeof args === "object" && !Array.isArray(args) ? Object.keys(args).sort() : [];
    const ordered = {};
    for (const key of keys) ordered[key] = args[key];
    encoded = JSON.stringify(ordered ?? null);
  } catch {
    encoded = String(args);
  }
  return `${String(tool || "")}:${encoded}`;
}
