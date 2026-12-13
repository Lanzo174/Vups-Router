import { PlayCircle } from "@phosphor-icons/react";
import { taskActionsFor } from "../tasks/taskRunView.js";

// Clarification questions are asked from the bottom HITL question box
// (HitlQuestionBox in ChatPage), which replaces the chat input while a
// question is pending. This panel keeps only task actions and real errors.

export default function TaskTurnPanel({
  view,
  pending = "",
  error = "",
  onCancel,
  onResume,
  onRefresh,
  onAnswer
}) {
  const task = view?.task || {};
  const taskId = String(task.taskId || view?.taskId || "");
  if (!taskId) return null;
  const actions = taskActionsFor(task);
  const busy = token => pending === `${taskId}:${token}`;
  // Stop lives in the composer (square Stop replaces Send while busy) and
  // re-reading is background refresh — neither renders in the activity area.
  const hasVisibleAction = actions.resume;

  // ThoughtLine (in AgentActivity) is the only visible activity indicator.
  // This panel keeps only functional surfaces: a real error line and task
  // actions. Status summaries, plan counters, execution details and
  // metadata are no longer rendered in chat.
  if (!error && !hasVisibleAction) return null;

  return (
    <div className="vr-task-turn">
      {error ? <div className="vr-inline-error">{error}</div> : null}
      <div className="vr-task-actions">
        {actions.resume ? (
          <button
            type="button"
            className="vr-task-action"
            disabled={Boolean(pending)}
            aria-busy={busy("resume")}
            onClick={() => onResume(taskId)}
            title="Put this waiting run back in the queue"
          >
            <PlayCircle size={14} aria-hidden="true" />
            <span>{busy("resume") ? "Resuming…" : "Resume"}</span>
          </button>
        ) : null}
      </div>
    </div>
  );
}