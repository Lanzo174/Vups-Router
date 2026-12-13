import fs from "node:fs";
import assert from "node:assert/strict";
import test from "node:test";
import axios from "axios";
import { apiClient } from "../src/services/api.js";
import { postTaskToolResult } from "../src/services/taskApi.js";
import { durableChatRun, taskRunRequest } from "../src/tasks/taskSubmission.js";
import {
  collectPendingToolOperations,
  createTaskToolOperationRunner,
  serializeToolResult
} from "../src/tasks/taskToolExecutor.js";
import { runLocalAgent } from "../src/localai/localAgent.js";
import { runLocalCombo } from "../src/localai/localComboRun.js";

const originalBaseURL = apiClient.defaults.baseURL;
const originalAdapter = apiClient.defaults.adapter;

test.afterEach(() => {
  apiClient.defaults.baseURL = originalBaseURL;
  apiClient.defaults.adapter = originalAdapter;
});

function stubBackend(reply) {
  const requests = [];
  apiClient.defaults.baseURL = "https://api.example.test/api";
  apiClient.defaults.adapter = async config => {
    const request = {
      method: String(config.method || "get").toUpperCase(),
      url: config.url,
      data: config.data ? JSON.parse(config.data) : undefined
    };
    requests.push(request);
    return { data: reply ?? {}, status: 200, statusText: "OK", headers: {}, config };
  };
  return requests;
}

function view(task) {
  return {
    taskId: task.taskId,
    state: task.state,
    conversationId: task.conversationId,
    task
  };
}

function pendingTask(overrides = {}) {
  return {
    taskId: "tsk_aaaaaaaaaaaaaaaaaaaaaaaa",
    state: "executing_tool",
    conversationId: "conv_active",
    toolOperations: [{
      operationId: "tool_op_1",
      callId: "call_1",
      tool: "write_file",
      path: "notes.txt",
      status: "pending",
      arguments: '{"path":"notes.txt","content":"hello"}'
    }],
    ...overrides
  };
}

test("postTaskToolResult posts the bounded result contract and returns duplicate state", async () => {
  const requests = stubBackend({ task: { taskId: "tsk_a", state: "running" }, duplicate: true });
  const result = await postTaskToolResult("tsk_a", {
    operationId: "tool_op_1",
    result: "wrote 5 bytes",
    ok: true
  });
  assert.equal(result.duplicate, true);
  assert.equal(result.task.state, "running");
  assert.equal(requests[0].method, "POST");
  assert.equal(requests[0].url, "/tasks/tsk_a/tool-results");
  assert.deepEqual(requests[0].data, { operationId: "tool_op_1", result: "wrote 5 bytes", ok: true });
});

test("durable submission carries explicit desktopTools for Single, Custom and Combo alike", () => {
  assert.equal(durableChatRun({ prompt: "go", desktopTools: true }), true);
  assert.equal(durableChatRun({ prompt: "go", combo: true, desktopTools: true }), true);
  assert.equal(taskRunRequest({ prompt: "go", desktopTools: true }).desktopTools, true);
  assert.equal(taskRunRequest({ prompt: "go", combo: true, desktopTools: true }).desktopTools, true);
  assert.equal(taskRunRequest({ prompt: "go" }).desktopTools, false);
});

test("pending detection separates the active conversation from background work", () => {
  const active = pendingTask();
  const background = pendingTask({
    taskId: "tsk_bbbbbbbbbbbbbbbbbbbbbbbb",
    conversationId: "conv_other",
    toolOperations: [{
      operationId: "tool_op_2", callId: "call_2", tool: "read_file", path: "a.txt",
      status: "pending", arguments: '{"path":"a.txt"}'
    }]
  });
  const done = pendingTask({
    taskId: "tsk_cccccccccccccccccccccccc",
    state: "completed",
    toolOperations: [{ operationId: "tool_op_3", tool: "write_file", status: "completed" }]
  });
  const found = collectPendingToolOperations(
    [view(active), view(background), view(done)],
    { activeConversationId: "conv_active" }
  );
  assert.deepEqual(found.active.map(entry => entry.operation.operationId), ["tool_op_1"]);
  assert.deepEqual(found.background.map(entry => entry.operation.operationId), ["tool_op_2"]);
});

test("serializeToolResult keeps executor truth and bounds oversized payloads", () => {
  assert.deepEqual(
    serializeToolResult({ ok: true, data: { path: "notes.txt" } }),
    { result: '{"ok":true,"data":{"path":"notes.txt"}}', ok: true, code: "" }
  );
  assert.deepEqual(
    serializeToolResult({ ok: false, error: { code: "approval_denied", message: "Denied." } }),
    {
      result: '{"ok":false,"error":{"code":"approval_denied","message":"Denied."}}',
      ok: false,
      code: "approval_denied"
    }
  );
  const huge = serializeToolResult({ ok: true, data: { content: "x".repeat(30000) } });
  assert.equal(huge.ok, true);
  assert.ok(huge.result.length <= 20000);
});

test("runner executes once through the native bridge and posts the exact result", async () => {
  const executed = [];
  const posts = [];
  const runner = createTaskToolOperationRunner({
    executeTool: async (tool, args, options) => {
      executed.push({ tool, args, options });
      return { ok: true, data: { path: args.path } };
    },
    postToolResult: async (taskId, payload) => { posts.push({ taskId, payload }); return { duplicate: false }; },
    fetchTask: async () => pendingTask()
  });

  const first = await runner.run(view(pendingTask()));
  const second = await runner.run(view(pendingTask()));
  assert.equal(first.status, "posted");
  assert.equal(second.status, "duplicate_local");
  assert.equal(executed.length, 1);
  assert.deepEqual(executed[0].args, { path: "notes.txt", content: "hello" });
  assert.equal(executed[0].options.operationId, "tool_op_1");
  assert.equal(posts.length, 1);
  assert.deepEqual(posts[0].payload, {
    operationId: "tool_op_1",
    result: '{"ok":true,"data":{"path":"notes.txt"}}',
    ok: true
  });
});

test("a failed post retries the post with the cached result, never a second execution", async () => {
  let executions = 0;
  let attempts = 0;
  const runner = createTaskToolOperationRunner({
    executeTool: async () => { executions += 1; return { ok: true, data: { n: executions } }; },
    postToolResult: async () => {
      attempts += 1;
      if (attempts === 1) throw new Error("network down");
      return { duplicate: false };
    },
    fetchTask: async () => pendingTask()
  });

  await assert.rejects(() => runner.run(view(pendingTask())));
  const retry = await runner.run(view(pendingTask()));
  assert.equal(retry.status, "posted");
  assert.equal(executions, 1);
  assert.equal(attempts, 2);
});

test("a persisted executed marker survives refresh without re-executing", async () => {
  const store = new Map();
  const storage = {
    getItem: key => store.get(key) ?? null,
    setItem: (key, value) => store.set(key, value)
  };
  let executions = 0;
  const posts = [];
  const runner = createTaskToolOperationRunner({
    storage,
    executeTool: async () => { executions += 1; return { ok: true, data: {} }; },
    postToolResult: async (taskId, payload) => { posts.push(payload); return { duplicate: false }; },
    fetchTask: async () => pendingTask()
  });

  // Simulate a previous page lifetime that executed but died before posting.
  storage.setItem("vr.taskToolExecuted:tool_op_1", JSON.stringify({
    result: '{"ok":true,"data":{"recovered":true}}', ok: true, code: ""
  }));
  const result = await runner.run(view(pendingTask()));
  assert.equal(result.status, "posted");
  assert.equal(executions, 0);
  assert.deepEqual(posts, [{
    operationId: "tool_op_1",
    result: '{"ok":true,"data":{"recovered":true}}',
    ok: true
  }]);
});

test("permission denial from the native executor is posted truthfully and never retried locally", async () => {
  const posts = [];
  let executions = 0;
  const runner = createTaskToolOperationRunner({
    executeTool: async () => {
      executions += 1;
      return { ok: false, error: { code: "approval_denied", message: "The user denied this." } };
    },
    postToolResult: async (taskId, payload) => { posts.push(payload); return { duplicate: false }; },
    fetchTask: async () => pendingTask()
  });

  await runner.run(view(pendingTask()));
  await runner.run(view(pendingTask()));
  assert.equal(executions, 1);
  assert.equal(posts.length, 1);
  assert.equal(posts[0].ok, false);
  assert.equal(posts[0].code, "approval_denied");
});

test("a cancelled task is never executed", async () => {
  let executions = 0;
  const runner = createTaskToolOperationRunner({
    executeTool: async () => { executions += 1; return { ok: true }; },
    postToolResult: async () => { throw new Error("must not post"); },
    fetchTask: async () => pendingTask({ state: "cancelled" })
  });
  const result = await runner.run(view(pendingTask({ state: "cancelled" })));
  assert.equal(result.status, "cancelled");
  assert.equal(executions, 0);
});

test("summary operations without arguments are completed from the detail read", async () => {
  const executions = [];
  const summaryTask = pendingTask({
    toolOperations: [{ operationId: "tool_op_1", callId: "call_1", tool: "write_file", status: "pending" }]
  });
  const runner = createTaskToolOperationRunner({
    executeTool: async (tool, args) => { executions.push(args); return { ok: true, data: {} }; },
    postToolResult: async () => ({ duplicate: false }),
    fetchTask: async () => pendingTask()
  });
  const result = await runner.run(view(summaryTask));
  assert.equal(result.status, "posted");
  assert.deepEqual(executions, [{ path: "notes.txt", content: "hello" }]);
});

test("an operation whose arguments cannot be read is failed truthfully instead of executed blind", async () => {
  const posts = [];
  let executions = 0;
  const runner = createTaskToolOperationRunner({
    executeTool: async () => { executions += 1; return { ok: true }; },
    postToolResult: async (taskId, payload) => { posts.push(payload); return { duplicate: false }; },
    fetchTask: async () => pendingTask({
      toolOperations: [{ operationId: "tool_op_1", callId: "call_1", tool: "write_file", status: "pending" }]
    })
  });
  const result = await runner.run(view(pendingTask({
    toolOperations: [{ operationId: "tool_op_1", callId: "call_1", tool: "write_file", status: "pending" }]
  })));
  assert.equal(result.status, "posted");
  assert.equal(executions, 0);
  assert.equal(posts[0].ok, false);
  assert.equal(posts[0].code, "tool_arguments_unavailable");
});

test("durable executor operations are answerable approval prompts, not auto-denied foreigners", () => {
  // Reproduced live: a durable op carries the backend operation id, which
  // never equals the local streaming turn id, so the approval handler denied
  // it instantly and no card ever rendered.
  const chatPage = fs.readFileSync(new URL("../src/ChatPage.jsx", import.meta.url), "utf8");
  const hook = fs.readFileSync(new URL("../src/tasks/useTaskToolExecutor.js", import.meta.url), "utf8");
  assert.match(hook, /activeOperationIds/);
  assert.match(chatPage, /activeOperationIdsRef/);
  assert.match(chatPage, /isDurableOperation/);
  assert.match(chatPage, /has\(prompt\.operationId\)/);
});

test("planner refuses to execute a recorded operation for a greeting task", async () => {
  let executions = 0;
  const posts = [];
  const runner = createTaskToolOperationRunner({
    executeTool: async () => { executions += 1; return { ok: true, data: {} }; },
    postToolResult: async (taskId, payload) => { posts.push(payload); return { duplicate: false }; },
    fetchTask: async () => pendingTask()
  });
  const greetingTask = pendingTask({ description: "hii" });
  const result = await runner.run(view(greetingTask));
  assert.equal(result.status, "posted");
  assert.equal(executions, 0, "native executor never invoked for a greeting");
  assert.equal(posts[0].ok, false);
  assert.equal(posts[0].code, "not_requested");
});

test("local fallback reuses a completed tool step instead of executing it again", async () => {
  const priorResult = {
    ok: true,
    data: { terminal: "Windows Terminal", name: "OpenCode", programStarted: true }
  };
  let executions = 0;
  const replies = [
    { content: "", toolCalls: [{ function: { name: "open_terminal", arguments: '{"program":"opencode"}' } }] },
    { content: "OpenCode is open." }
  ];
  const result = await runLocalAgent({
    model: "llama3.2:3b",
    messages: [{ role: "user", content: "Open OpenCode in terminal." }],
    task: "Open OpenCode in terminal.",
    priorSteps: [{
      id: "local_router_1",
      tool: "open_terminal",
      label: "Opening a terminal",
      args: { program: "opencode" },
      ok: true,
      result: priorResult
    }],
    executeTool: async () => { executions += 1; return priorResult; },
    callModel: async () => replies.shift() || { content: "" }
  });
  assert.equal(executions, 0);
  assert.match(result.content, /Tool result — Opening a terminal:/);
});

test("local combo fallback carries completed tool steps into the replacement stage", async () => {
  const seenPriorSteps = [];
  const completedStep = {
    id: "local_router_1",
    tool: "open_terminal",
    label: "Opening a terminal",
    args: { program: "opencode" },
    ok: true,
    result: { ok: true, data: { terminal: "Windows Terminal", name: "OpenCode" } }
  };
  const outcome = await runLocalCombo({
    models: [
      { name: "first:3b", capabilities: ["chat"] },
      { name: "second:3b", capabilities: ["chat"] }
    ],
    task: "Open OpenCode in terminal.",
    plan: {
      ok: true,
      stages: [{ role: "final", model: "first:3b", final: true }],
      attachments: { essential: false }
    },
    callModel: async () => "unused",
    callAgent: async (name, options) => {
      seenPriorSteps.push(options.priorToolSteps || []);
      if (name === "first:3b") {
        const error = new Error("model crashed after the tool ran");
        error.steps = [completedStep];
        throw error;
      }
      return { content: "Fallback finished with the earlier tool result.", steps: [completedStep] };
    }
  });
  assert.equal(outcome.finalAnswer, "Fallback finished with the earlier tool result.");
  assert.deepEqual(seenPriorSteps[0], []);
  assert.equal(seenPriorSteps[1].length, 1);
  assert.equal(seenPriorSteps[1][0].tool, "open_terminal");
});
