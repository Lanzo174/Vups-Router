import { safeFilePath } from "./codeFiles.js";

export const ACTIVITY_STATUS = Object.freeze({
  RUNNING: "running",
  COMPLETED: "completed",
  FAILED: "failed",
  CANCELLED: "cancelled"
});

const PROGRESS_STATUSES = new Set(Object.values(ACTIVITY_STATUS));

const PHASE_LABELS = {
  request: "Waiting for model",
  waiting: "Waiting for model",
  responding: "Generating response",
  reasoning: "Thinking",
  generating_code: "Generating code",
  preparing_files: "Preparing files",
  plugin_tools: "Running tools",
  approval: "Waiting for approval",
  reconnecting: "Reconnecting"
};

const ACTIVE_TURN_STATUSES = new Set(["pending", "streaming"]);

/** Seconds between the real turn start and its end (or now while running). */
export function measuredSeconds({ startedAt = null, endedAt = null, now = Date.now() } = {}) {
  if (!Number.isFinite(startedAt)) return null;
  const end = Number.isFinite(endedAt) ? endedAt : now;
  if (!Number.isFinite(end) || end < startedAt) return null;
  return (end - startedAt) / 1000;
}

export function isActiveActivity(turnStatus) {
  return ACTIVE_TURN_STATUSES.has(turnStatus);
}

/** How long a settled turn keeps its steps on screen so they tick green first. */
export const ACTIVITY_COLLAPSE_HOLD_MS = 700;

/**
 * Whether a finished turn should fold its step list away by itself.
 *
 * A turn the reader never watched run (loaded from history) is already folded,
 * so it must not animate, and a reader who opened the steps themselves keeps
 * them open. A failed turn stays expanded because the failing step is the
 * answer to "what went wrong".
 */
export function shouldAutoCollapseActivity({
  active = false,
  status = ACTIVITY_STATUS.COMPLETED,
  userToggled = false,
  ranLive = false
} = {}) {
  if (active || !ranLive || userToggled) return false;
  return status !== ACTIVITY_STATUS.FAILED;
}

function cleanProgress(message) {
  return String(message || "")
    .replace(/(?:\uFFFD|â€¦|\u2026)[\s\S]*$/u, "")
    .replace(/\s+/g, " ")
    .trim();
}

export function progressFilePath(message) {
  const text = cleanProgress(message);
  const match = /^Generating\s+(.+?)(?:\s*(?:\u2026|\.{3}))?$/i.exec(text);
  if (!match) return "";
  return safeFilePath(match[1]);
}

export function progressLabel(phase, message = "") {
  const mapped = userProgressLabel({ phase, message });
  if (mapped?.label) return mapped.label;
  if (PHASE_LABELS[phase]) return PHASE_LABELS[phase];
  if (phase === "generating_file") {
    const path = progressFilePath(message);
    const name = path.split("/").pop();
    return name ? `Writing ${name}` : "Writing files";
  }
  return cleanProgress(message).replace(/Generating your code.*$/i, "Generating code").slice(0, 80) || "Generating response";
}

/**
 * The user-facing wording for one internal progress event. The stored event
 * (backend log, task record) keeps the raw message and codes for diagnosis;
 * what reaches the transcript is one concise line per meaningful transition:
 * model selection and per-candidate quota failures collapse into a single
 * fallback row, round chatter ("X answered in 22s") is dropped, and tool
 * calls read as the action the user asked for instead of tool names.
 * Returns null for rows that should not be shown at all.
 */
export function userProgressLabel(event = {}) {
  const message = cleanProgress(event.message);
  const phase = String(event.phase || "");
  if (/preparing the conversation|preparing.*model selection|asking the model/i.test(message)) {
    return { label: "Understanding your request…", key: "user:understanding" };
  }
  if (
    /trying \d+ models|exhausted its quota|exhausted its credits|switching to .*model|quota_exhausted/i.test(message) ||
    (String(event.code || "") === "quota_exhausted" && phase === "provider")
  ) {
    return { label: "AI model unavailable. Trying another configured model…", key: "user:model-fallback" };
  }
  if (/checking the answer and saving/i.test(message)) {
    return { label: "Verifying the results…", key: "user:verifying" };
  }
  if (phase === "provider" && /answered|agent completed/i.test(message)) return { skip: true };
  if (phase === "tool") {
    const tool = String(event.tool || "").trim();
    const remainder = tool && message.startsWith(`${tool} `)
      ? cleanProgress(message.slice(tool.length + 1))
      : "";
    // The remainder of a settled row is a status word ("completed"), never
    // the subject. The subject is the target the row actually carries.
    const subjectText = cleanProgress(event.path) || cleanProgress(event.query) ||
      (/^(completed|failed|running|cancelled)\b/i.test(remainder) ? "" : remainder);
    const subject = subjectText && !/\s{2,}/.test(subjectText) ? subjectText.split(/[\\/]/).pop() : "";
    switch (tool) {
      case "launch_app":
      case "launch_application":
      case "open_application":
      case "open_terminal":
        return { label: subject ? `Opening ${subject}…` : "Opening the app…" };
      case "open_url":
        return { label: subject ? `Opening ${subject}…` : "Opening the page…" };
      case "capture_screen":
        return { label: "Capturing the screenshot…" };
      case "web_search":
        return { label: `Searching for ${subject || "information"}…` };
      case "search_images":
        return { label: subject ? `Searching for ${subject} images…` : "Searching for images…" };
      case "generate_image":
        return { label: "Generating your image…" };
      case "focus_window":
      case "switch_application":
        return { label: subject ? `Switching to ${subject}…` : "Switching to the window…" };
      case "list_open_windows":
      case "list_windows":
      case "inspect_window":
      case "inspect_accessibility_tree":
      case "get_active_window":
      case "get_application_status":
      case "list_monitors":
        return { label: "Looking at the screen…" };
      case "mouse_click":
      case "mouse_double_click":
      case "mouse_move":
      case "mouse_drag":
      case "mouse_scroll":
      case "mouse_down":
      case "mouse_up":
      case "keyboard_type":
      case "keyboard_press":
      case "keyboard_hotkey":
      case "keyboard_shortcuts":
      case "keyboard_down":
      case "keyboard_up":
      case "ui_automation_invoke":
      case "ui_automation_set_text":
        return { label: "Using the app…" };
      default:
        return null;
    }
  }
  return null;
}

function eventKey(phase, path, label) {
  if (phase === "generating_file") return path ? `file:${path}` : "files";
  if (PHASE_LABELS[phase]) return phase;
  return `${phase || "progress"}:${label.toLowerCase().replace(/[^a-z0-9]+/g, "-")}`;
}

/**
 * Normalizes a stream progress update into one stable activity row. The id is
 * scoped to the request run so a continuation starts its own rows while older
 * completed rows remain in the conversation.
 */
export function progressEvent(progress = {}, { runId = "run", at = Date.now() } = {}) {
  const phase = String(progress.phase || "progress");
  if (phase === "complete" || phase === "done") return null;
  const label = progressLabel(phase, progress.message);
  const filePath = phase === "generating_file" ? progressFilePath(progress.message) : "";
  const id = `${runId}:${eventKey(phase, filePath, label)}`;
  return {
    id,
    phase,
    label,
    summary: (PHASE_LABELS[phase] || phase === "generating_file")
      ? ""
      : cleanProgress(progress.message).slice(0, 120),
    status: ACTIVITY_STATUS.RUNNING,
    startedAt: at,
    endedAt: null,
    filePath
  };
}

/**
 * Adds an operation. Starting a new operation closes the previous running one,
 * and repeated progress for the same phase/file updates the same row.
 */
export function applyActivityProgress(events = [], progress = {}, options = {}) {
  const event = progressEvent(progress, options);
  if (!event) return settleActivity(events, ACTIVITY_STATUS.COMPLETED, options.at);
  const list = Array.isArray(events) ? events : [];
  if (list.some(item => item.id === event.id)) return list;
  const at = options.at ?? Date.now();
  const closed = list.map(item =>
    item.status === ACTIVITY_STATUS.RUNNING
      ? { ...item, status: ACTIVITY_STATUS.COMPLETED, endedAt: at }
      : item
  );
  return [...closed, event];
}

/**
 * A permission wait that reaches the end of its turn with no decision reported
 * cannot be closed as completed: nothing was granted and nothing ran. The
 * backend's stored log closes the same row with this exact sentence and a
 * cancelled status, so a turn watched live and the same turn after a refresh
 * say the same thing about it.
 */
export const UNREPORTED_APPROVAL_LABEL = "The approval wait ended without a reported decision";

export function settleActivity(events = [], status = ACTIVITY_STATUS.COMPLETED, at = Date.now()) {
  let changed = false;
  const next = (Array.isArray(events) ? events : []).map(event => {
    if (event.status !== ACTIVITY_STATUS.RUNNING) return event;
    changed = true;
    if (event.phase !== "approval") return { ...event, status, endedAt: at };
    return { ...event, status: ACTIVITY_STATUS.CANCELLED, label: UNREPORTED_APPROVAL_LABEL, endedAt: at };
  });
  return changed ? next : events;
}

/**
 * The stable identity of one progress row. A row the server keyed to a tool
 * call keeps that key for its whole life, so the line that said "running" is
 * the same line that later says "completed" instead of becoming a second entry.
 */
export function progressRowKey(event, runId = "run") {
  const key = String(event?.key || "").trim();
  if (key) return `${runId}:k:${key}`;
  const callId = String(event?.callId || "").trim();
  if (callId) {
    // One call can be two facts: what the tool returned, and the skill whose
    // instruction file that return carried. Tool rows keep the bare call id so
    // the line the app raised and the server's authoritative line stay one
    // line; any other phase sharing that id is a different statement.
    const phase = String(event?.phase || "").trim();
    return phase && phase !== "tool"
      ? `${runId}:call:${phase}:${callId}`
      : `${runId}:call:${callId}`;
  }
  return Number.isFinite(event?.seq) ? `${runId}:seq:${event.seq}` : `${runId}:row`;
}

/**
 * One row of the durable task log the server keeps. Every field comes from an
 * event the server derived from a payload it actually received — nothing here
 * is timed, estimated or phrased by the client.
 */
export function activityRowFromProgress(event, { runId = "run", at = null } = {}) {
  if (!event || typeof event !== "object") return null;
  const message = cleanProgress(event.message);
  if (!message) return null;
  // Internal round chatter and per-candidate fallback noise never become
  // rows; the phases that remain collapse onto one row each (see
  // userProgressLabel). The raw event stays in the stored task log.
  const mapped = userProgressLabel(event);
  if (mapped?.skip) return null;
  const status = PROGRESS_STATUSES.has(event.status)
    ? event.status
    : ACTIVITY_STATUS.COMPLETED;
  const stamp = Number.isFinite(Date.parse(event.at)) ? Date.parse(event.at) : at;
  const running = status === ACTIVITY_STATUS.RUNNING;
  // Tool rows arrive as "{tool} {path}": the operation name is the label and
  // the path travels separately, so the display can show it once per file.
  const toolName = String(event.tool || "").trim();
  const messageRemainder = toolName && message.startsWith(`${toolName} `)
    ? message.slice(toolName.length + 1)
    : "";
  const labelFromMessage = cleanProgress(event.label).slice(0, 80)
    || (messageRemainder && /[\\/]/.test(messageRemainder) ? toolName : message.slice(0, 80));
  const isFallbackRow = mapped?.key === "user:model-fallback";
  return {
    id: mapped?.key ? `${runId}:k:${mapped.key}` : progressRowKey(event, runId),
    seq: Number.isFinite(event.seq) ? event.seq : null,
    phase: String(event.phase || "progress"),
    // The app owns the wording of a local operation ("Writing a local file");
    // the server's machine sentence stays the fallback for everything else.
    label: mapped?.label || labelFromMessage,
    summary: !isFallbackRow && status === ACTIVITY_STATUS.FAILED && event.code ? `Failed: ${cleanProgress(event.code)}` : "",
    status,
    startedAt: stamp,
    endedAt: running ? null : stamp,
    filePath: cleanProgress(event.path)
  };
}

/**
 * Merge incoming progress rows into the visible list by identity. A row only
 * ever moves forward: a settled operation is never reopened by a replayed
 * "running" line, and an unchanged line leaves the list untouched so the
 * transcript does not re-render on every round.
 */
export function applyProgressRows(events = [], incoming = [], options = {}) {
  const list = Array.isArray(events) ? events : [];
  let next = list;
  for (const event of Array.isArray(incoming) ? incoming : []) {
    const row = activityRowFromProgress(event, options);
    if (!row) continue;
    const index = next.findIndex(item => item.id === row.id);
    if (index < 0) {
      next = [...next, row];
      continue;
    }
    const existing = next[index];
    if (existing.status !== ACTIVITY_STATUS.RUNNING && row.status === ACTIVITY_STATUS.RUNNING) {
      continue;
    }
    const merged = {
      ...existing,
      ...row,
      startedAt: existing.startedAt ?? row.startedAt,
      endedAt: row.status === ACTIVITY_STATUS.RUNNING ? existing.endedAt : row.endedAt,
      seq: existing.seq ?? row.seq
    };
    // Clocks differ between the app and the server by milliseconds; a line the
    // reader already has is not repainted because its stamp moved.
    if (
      merged.status === existing.status &&
      merged.label === existing.label &&
      merged.summary === existing.summary &&
      merged.filePath === existing.filePath
    ) {
      continue;
    }
    next = next.map((item, position) => (position === index ? merged : item));
  }
  return next;
}

/**
 * Consecutive tool calls become one group, because a round that asked for four
 * files is one piece of work to the reader, not four. Everything else — a
 * command's outcome, the model's own sentence, an approval wait — stays a row of
 * its own, since each of those states a fact a tool name does not.
 *
 * A group keeps the id of its first member, so a round that grows from one call
 * to three updates the same line instead of remounting it.
 */
export function groupActivityRows(rows = []) {
  const groups = [];
  for (const row of Array.isArray(rows) ? rows : []) {
    if (!row) continue;
    const last = groups[groups.length - 1];
    if (last?.kind === "tools" && row.phase === "tool") {
      last.rows.push(row);
      continue;
    }
    if (row.phase === "tool") {
      groups.push({ kind: "tools", rows: [row] });
    } else {
      groups.push({ kind: "row", rows: [row] });
    }
  }
  return groups;
}

/** Completed turns restored from history expose their real generated files. */
export function activityFromArtifact(files = []) {
  return (Array.isArray(files) ? files : [])
    .filter(file => file && typeof file.path === "string" && String(file.content || "").trim())
    .map(file => ({
      id: `artifact:${file.path}`,
      phase: "artifact",
      label: "Generated file",
      summary: "",
      status: file.complete === false ? ACTIVITY_STATUS.RUNNING : ACTIVITY_STATUS.COMPLETED,
      startedAt: null,
      endedAt: null,
      filePath: file.path
    }));
}

/**
 * Real generated files are shown as activity rows even when the stream did not
 * report every file operation (for example, history loaded from the backend).
 */
export function mergeActivityFiles(events = [], files = []) {
  const list = Array.isArray(events) ? events : [];
  const known = new Set(list.map(event => event?.filePath).filter(Boolean));
  const extras = activityFromArtifact(files).filter(event => !known.has(event.filePath));
  return extras.length > 0 ? [...list, ...extras] : list;
}

/**
 * Canonical identity for display dedupe: Windows paths compare equal across
 * case and separator style, so `C:\Work\README.md` and `c:/work/readme.md`
 * are the same file for display purposes (never for execution).
 */
export function canonicalPathKey(value) {
  return String(value || "")
    .replace(/\//g, "\\")
    .replace(/\\+$/, "")
    .toLowerCase();
}

/**
 * The path text each row should show: the full path the first time a file is
 * touched in this list, then a concise name. A later file that merely shares
 * a basename keeps enough parent context to stay distinguishable.
 */
export function displayPathsForRows(rows = []) {
  const seen = new Set();
  const basenames = new Map();
  return (Array.isArray(rows) ? rows : []).map(row => {
    const filePath = String(row?.filePath || "");
    if (!filePath) return "";
    const canonical = canonicalPathKey(filePath);
    const parts = filePath.replace(/\//g, "\\").split("\\").filter(Boolean);
    const base = parts[parts.length - 1] || filePath;
    const baseKey = base.toLowerCase();
    if (!seen.has(canonical)) {
      seen.add(canonical);
      if (!basenames.has(baseKey)) basenames.set(baseKey, new Set());
      basenames.get(baseKey).add(canonical);
      return filePath;
    }
    const distinct = basenames.get(baseKey);
    if (distinct && distinct.size > 1) {
      const parent = parts[parts.length - 2] || "";
      return parent ? `${parent}\\${base}` : base;
    }
    return base;
  });
}

export function formatElapsed(ms) {
  if (!Number.isFinite(ms) || ms < 0) return "";
  const seconds = Math.floor(ms / 1000);
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  const rest = seconds % 60;
  if (minutes < 60) return `${minutes}m ${rest}s`;
  const hours = Math.floor(minutes / 60);
  return `${hours}h ${minutes % 60}m`;
}
