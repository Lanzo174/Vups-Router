/**
 * The client half of a durable desktop tool operation.
 *
 * The backend worker records one pending operation and waits. This module
 * finds those operations on tracked tasks, runs each exactly once through the
 * caller's native executor, and posts the truthful result back. The executed
 * payload is cached (in memory, and in session storage when provided) before
 * the post is attempted, so a failed post or a refresh retries the post —
 * never the filesystem operation.
 */

export const MAX_TOOL_RESULT_CHARS = 20000;

import { classifyRequestIntent } from "../localai/intentGate.js";

const TERMINAL_STATES = new Set(["completed", "failed", "cancelled"]);

export function isPendingToolOperation(operation) {
  return operation?.status === "pending" || operation?.status === "running";
}

function taskOf(entry) {
  if (!entry || typeof entry !== "object") return null;
  if (entry.task && typeof entry.task === "object") return entry.task;
  return entry;
}

function taskIdOf(entry, task) {
  return String(entry?.taskId || task?.taskId || "");
}

function conversationIdOf(entry, task) {
  return entry?.conversationId ?? task?.conversationId ?? null;
}

function stateOf(entry, task) {
  return entry?.state || task?.state || "";
}

/**
 * Pending operations across tracker views (or raw task records), split by
 * whether they belong to the conversation on screen. Background operations
 * are reported, never silently executed.
 */
export function collectPendingToolOperations(tasks, { activeConversationId = "" } = {}) {
  const active = [];
  const background = [];
  for (const entry of Array.isArray(tasks) ? tasks : []) {
    const task = taskOf(entry);
    if (!task) continue;
    const taskId = taskIdOf(entry, task);
    if (!taskId) continue;
    const conversationId = conversationIdOf(entry, task);
    const state = stateOf(entry, task);
    if (TERMINAL_STATES.has(state)) continue;
    for (const operation of task.toolOperations || []) {
      if (!isPendingToolOperation(operation) || !operation?.operationId) continue;
      const found = { taskId, conversationId, state, operation, task };
      if (activeConversationId && conversationId && String(conversationId) === String(activeConversationId)) {
        active.push(found);
      } else {
        background.push(found);
      }
    }
  }
  return { active, background };
}

export function serializeToolResult(result) {
  const ok = result?.ok === true;
  const code = ok
    ? ""
    : String(result?.error?.code || result?.code || "tool_failed").slice(0, 60);
  let serialized;
  try {
    serialized = JSON.stringify(result ?? { ok });
  } catch {
    serialized = JSON.stringify({
      ok: false,
      error: { code: "tool_result_unserializable", message: "The tool result could not be encoded." }
    });
    return { result: serialized, ok: false, code: "tool_result_unserializable" };
  }
  if (serialized.length <= MAX_TOOL_RESULT_CHARS) return { result: serialized, ok, code };
  const skeleton = {
    ok,
    ...(code ? { code } : {}),
    truncated: true,
    content: ""
  };
  const budget = Math.max(0, MAX_TOOL_RESULT_CHARS - JSON.stringify(skeleton).length);
  skeleton.content = serialized.slice(0, budget);
  const last = skeleton.content.charCodeAt(skeleton.content.length - 1);
  if (last >= 0xd800 && last <= 0xdbff) skeleton.content = skeleton.content.slice(0, -1);
  let bounded = JSON.stringify(skeleton);
  while (bounded.length > MAX_TOOL_RESULT_CHARS && skeleton.content.length > 0) {
    skeleton.content = skeleton.content.slice(0, Math.max(0, skeleton.content.length - (bounded.length - MAX_TOOL_RESULT_CHARS) - 8));
    bounded = JSON.stringify(skeleton);
  }
  return { result: bounded, ok, code };
}

function failurePayload(code, message) {
  return {
    result: JSON.stringify({ ok: false, error: { code, message } }),
    ok: false,
    code
  };
}

function executedStorageKey(operationId) {
  return `vr.taskToolExecuted:${operationId}`;
}

export function createTaskToolOperationRunner({
  executeTool,
  postToolResult,
  fetchTask = null,
  storage = null,
  onExecuted = null,
  onScreenshotCapture = null
} = {}) {
  if (typeof executeTool !== "function") throw new Error("A task tool executor is required.");
  if (typeof postToolResult !== "function") throw new Error("A task tool result poster is required.");

  const executedCache = new Map();
  const posted = new Set();
  const inFlight = new Map();

  function readStored(operationId) {
    try {
      const raw = storage?.getItem?.(executedStorageKey(operationId));
      if (!raw) return null;
      const parsed = JSON.parse(raw);
      if (typeof parsed?.result !== "string" || typeof parsed?.ok !== "boolean") return null;
      return { result: parsed.result, ok: parsed.ok, code: String(parsed.code || "") };
    } catch {
      return null;
    }
  }

  function writeStored(operationId, payload) {
    try {
      storage?.setItem?.(executedStorageKey(operationId), JSON.stringify(payload));
    } catch {
      // Session storage is a refresh guard, not the source of truth.
    }
  }

  function clearStored(operationId) {
    try {
      storage?.removeItem?.(executedStorageKey(operationId));
    } catch {
      // As above.
    }
  }

  async function resolveOperation(found) {
    let operation = found.operation;
    if (typeof operation?.arguments === "string" && operation.arguments) return operation;
    if (!fetchTask) return operation;
    const detail = await fetchTask(found.taskId).catch(() => null);
    const detailTask = detail?.task && typeof detail.task === "object" ? detail.task : detail;
    if (detailTask && TERMINAL_STATES.has(detailTask.state || "")) return null;
    const detailOperation = (detailTask?.toolOperations || []).find(
      row => row.operationId === operation.operationId
    );
    return detailOperation?.arguments ? detailOperation : operation;
  }

  async function run(entry) {
    const task = taskOf(entry);
    if (!task) return { status: "none" };
    const operation = entry?.operation && typeof entry.operation === "object"
      ? entry.operation
      : (task.toolOperations || []).find(row => isPendingToolOperation(row));
    const operationId = operation?.operationId;
    if (operationId && inFlight.has(operationId)) return inFlight.get(operationId);
    const promise = runOperation(entry, task, operation);
    if (operationId) {
      inFlight.set(operationId, promise);
      promise.finally(() => {
        if (inFlight.get(operationId) === promise) inFlight.delete(operationId);
      }).catch(() => {});
    }
    return promise;
  }

  async function runOperation(entry, task, operation) {
    const taskId = taskIdOf(entry, task);
    const state = stateOf(entry, task);
    if (!taskId || !operation?.operationId) return { status: "none" };
    if (TERMINAL_STATES.has(state)) return { status: "cancelled" };

    const operationId = operation.operationId;
    if (posted.has(operationId)) return { status: "duplicate_local" };

    // Defense in depth behind the backend intent gate: a conversational task
    // never reaches the native executor from this client either.
    const description = typeof task?.description === "string" ? task.description : "";
    if (description && classifyRequestIntent(description) === "none") {
      const payload = failurePayload(
        "not_requested",
        "This message does not ask for any action on this PC, so no tool was run."
      );
      await postToolResult(taskId, { operationId, result: payload.result, ok: false, code: payload.code });
      posted.add(operationId);
      return { status: "posted", duplicate: false };
    }

    let payload = executedCache.get(operationId) || readStored(operationId);
    if (!payload) {
      const resolved = await resolveOperation({ taskId, operation });
      if (!resolved) return { status: "cancelled" };
      if (typeof resolved.arguments !== "string" || !resolved.arguments) {
        payload = failurePayload(
          "tool_arguments_unavailable",
          "The pending tool arguments could not be read, so nothing was executed."
        );
      } else {
        let args = null;
        try {
          args = JSON.parse(resolved.arguments);
          if (!args || typeof args !== "object" || Array.isArray(args)) throw new Error("not an object");
        } catch {
          payload = failurePayload("invalid_arguments", "The pending tool arguments were not valid JSON.");
        }
        if (!payload) {
          let result;
          try {
            result = await executeTool(resolved.tool, args, { operationId, taskId });
          } catch (error) {
            result = {
              ok: false,
              error: {
                code: typeof error?.code === "string" && error.code ? error.code.slice(0, 60) : "tool_execution_failed",
                message: error?.message || "The Windows tool did not run."
              }
            };
          }
          // Screenshot pixels are delivered to the chat by the caller, never
          // through the 20k tool-result bound: hand the full capture over,
          // then post only its metadata to the worker.
          if (resolved.tool === "capture_screen" && typeof result?.data?.dataUrl === "string") {
            try {
              onScreenshotCapture?.(result.data, resolved, task);
            } catch {
              // Delivery is best-effort here; the posted result still
              // records that a screenshot was captured.
            }
            result = { ...result, data: { ...result.data, dataUrl: undefined, imageAttachedToTurn: true } };
          }
          payload = serializeToolResult(result);
          onExecuted?.(resolved.tool, result, resolved);
        }
      }
      executedCache.set(operationId, payload);
      writeStored(operationId, payload);
    }

    const postedResult = await postToolResult(taskId, {
      operationId,
      result: payload.result,
      ok: payload.ok === true,
      ...(payload.code ? { code: payload.code } : {})
    });
    posted.add(operationId);
    clearStored(operationId);
    return { status: "posted", duplicate: postedResult?.duplicate === true };
  }

  return { run };
}
