import { useEffect, useRef } from "react";
import { executeDesktopTool } from "../native/desktopTools.js";
import { fetchTask, postTaskToolResult } from "../services/taskApi.js";
import { collectPendingToolOperations, createTaskToolOperationRunner } from "./taskToolExecutor.js";

function sessionStorageAdapter() {
  if (typeof window === "undefined") return null;
  try {
    return window.sessionStorage;
  } catch {
    return null;
  }
}

/**
 * Runs durable desktop tool operations for the conversation on screen.
 *
 * The runner is created once per mount and always calls the latest callbacks
 * through a ref, so a rerender cannot execute an operation twice and a stale
 * closure cannot lose the current chat scope. Operations belonging to other
 * conversations are reported through `onBackgroundPending`, never run here.
 */
export function useTaskToolExecutor(tasks, {
  enabled = true,
  activeConversationId = "",
  executeTool,
  fetchTask: fetchTaskImpl,
  postToolResult,
  storage,
  onExecuted,
  onScreenshotCapture,
  onBackgroundPending
} = {}) {
  const callbacksRef = useRef({});
  callbacksRef.current = {
    executeTool,
    fetchTaskImpl,
    postToolResult,
    onExecuted,
    onScreenshotCapture,
    onBackgroundPending
  };
  const runnerRef = useRef(null);
  // Backend operation ids this hook is executing right now. The approval
  // handler consults this set so a durable prompt renders its card instead
  // of being auto-denied as a foreign operation.
  const activeOperationIdsRef = useRef(new Set());
  if (!runnerRef.current) {
    runnerRef.current = createTaskToolOperationRunner({
      executeTool: async (tool, args, options) => {
        const operationId = options?.operationId;
        if (operationId) activeOperationIdsRef.current.add(operationId);
        try {
          const custom = callbacksRef.current.executeTool;
          return custom
            ? await custom(tool, args, options)
            : await executeDesktopTool(tool, args, options);
        } finally {
          if (operationId) activeOperationIdsRef.current.delete(operationId);
        }
      },
      postToolResult: (taskId, payload) => {
        const custom = callbacksRef.current.postToolResult;
        return custom ? custom(taskId, payload) : postTaskToolResult(taskId, payload);
      },
      fetchTask: taskId => {
        const custom = callbacksRef.current.fetchTaskImpl;
        return custom ? custom(taskId) : fetchTask(taskId);
      },
      storage: storage ?? sessionStorageAdapter(),
      onExecuted: (tool, result, operation) => callbacksRef.current.onExecuted?.(tool, result, operation),
      onScreenshotCapture: (data, operation, task) => callbacksRef.current.onScreenshotCapture?.(data, operation, task)
    });
  }

  useEffect(() => {
    if (!enabled) return undefined;
    const { active, background } = collectPendingToolOperations(tasks, { activeConversationId });
    if (background.length > 0) callbacksRef.current.onBackgroundPending?.(background);
    for (const entry of active) {
      runnerRef.current.run(entry).catch(() => {
        // The tracker keeps polling; the cached executed payload means the
        // next pass retries the post, not the native operation.
      });
    }
    return undefined;
  }, [enabled, activeConversationId, tasks]);

  return { runner: runnerRef.current, activeOperationIdsRef };
}
