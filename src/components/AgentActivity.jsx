import { useEffect, useMemo, useState } from "react";
import {
  ACTIVITY_STATUS,
  measuredSeconds,
  mergeActivityFiles,
  userProgressLabel
} from "../chat/activity.js";
import ThoughtLine from "./reactbits/ThoughtLine.jsx";
import "./AgentActivity.css";

export default function AgentActivity({
  events = [],
  files = [],
  active = false,
  status = ACTIVITY_STATUS.COMPLETED,
  startedAt = null,
  completedAt = null,
  requestText = "",
  workspacePath = "",
  permissionLabel = "",
  className = ""
}) {
  const rows = useMemo(() => mergeActivityFiles(events, files), [events, files]);
  const [now, setNow] = useState(() => Date.now());

  useEffect(() => {
    if (!active) return undefined;
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [active]);

  const firstStartedAt = useMemo(() => {
    const values = rows.map(event => event.startedAt).filter(Number.isFinite);
    if (Number.isFinite(startedAt)) values.push(startedAt);
    return values.length > 0 ? Math.min(...values) : null;
  }, [rows, startedAt]);
  const lastEndedAt = useMemo(() => {
    const values = rows.map(event => event.endedAt).filter(Number.isFinite);
    if (Number.isFinite(completedAt)) values.push(completedAt);
    return values.length > 0 ? Math.max(...values) : null;
  }, [rows, completedAt]);

  const elapsedSeconds = useMemo(
    () =>
      measuredSeconds({
        startedAt: firstStartedAt,
        endedAt: active ? null : lastEndedAt,
        now
      }),
    [firstStartedAt, lastEndedAt, active, now]
  );
  // ThoughtLine is the single, exclusive activity indicator in chat. While
  // working it shows the default "Thinking…" label; when settled it shows
  // the component's own "Thought for ..." timer state (or a truthful
  // Failed/Stopped label). Real execution activity appears only as
  // ThoughtLine steps — user-facing milestone labels mapped from the actual
  // event rows, never model names, paths, plan counters or retry spam.
  const stepTexts = useMemo(() => {
    const out = [];
    for (const event of rows) {
      const mapped = userProgressLabel(event);
      let text = mapped?.skip ? "" : mapped?.label || event.label || "";
      // Provider attempts stay generic in the visible trace: no model names.
      if (/^Asking \S+/.test(text)) text = "Connecting to the model…";
      if (/returned no usable answer/i.test(text)) text = "Trying another configured model…";
      // Metadata churn (workspace paths, approval bookkeeping) stays in the
      // underlying record; the visible trace is activity only.
      if (/^(?:Working in|Working folder|Permissions? approved|Approval granted|Execution resumed)\b/i.test(text)) continue;
      if (/[A-Za-z]:\\/.test(text)) continue;
      if (text && out[out.length - 1] !== text) out.push(text);
    }
    return out;
  }, [rows]);
  const doneLabel =
    status === ACTIVITY_STATUS.FAILED
      ? "Failed"
      : status === ACTIVITY_STATUS.CANCELLED
        ? "Stopped"
        : "";

  if (rows.length === 0 && !active) return null;

  return (
    <section
      className={`vr-activity ${className}`.trim()}
      data-active={active ? "" : undefined}
      aria-label="Agent activity"
    >
      <ThoughtLine
        className="vr-activity__thought"
        working={active}
        label="Thinking…"
        doneLabel={doneLabel}
        glyph="sparkle"
        // Explicit white ink, per product requirement: the working label,
        // trace text and glyph stay visibly white regardless of inherited
        // parent colors. The component's own animation is unchanged.
        color="#FFFFFF"
        glyphColor="#FFFFFF"
        fontSize={13}
        breathPeriod={1.6}
        breathDepth={0.45}
        settleDuration={350}
        settleBlur={2}
        collapsible
        collapseOnSettle
        showTimer
        elapsed={elapsedSeconds}
        steps={stepTexts}
      />
    </section>
  );
}
