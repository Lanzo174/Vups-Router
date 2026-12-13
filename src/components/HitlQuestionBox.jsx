import React, { useEffect, useRef, useState } from "react";
import { X } from "@phosphor-icons/react";
import "./HitlQuestionBox.css";
import "./HitlQuestionBox.css";

/**
 * Human-in-the-Loop question box. Occupies the exact bottom position of the
 * normal chat input while a question is pending (the parent renders either
 * this box or the PromptBar, never both). Purely presentational: answers go
 * back through the caller's submit/skip callbacks using the existing
 * ask_user interfaces — no backend behavior lives here.
 *
 * questions: [{ question, options: [{ label, description?, recommended? }] }]
 * onSubmitAll(answers: string[]): answers[i] is the chosen label or custom
 *   text for question i, "" when that question was skipped.
 * onSkipAll(): every remaining question is skipped.
 */
export default function HitlQuestionBox({
  questions = [],
  onSubmitAll,
  onSkipAll,
  submitting = false,
  className = ""
}) {
  const total = Math.max(1, questions.length);
  const [index, setIndex] = useState(0);
  const [selected, setSelected] = useState(() => []);
  const [drafts, setDrafts] = useState(() => []);
  const submittedRef = useRef(false);
  const customRef = useRef(null);
  const optionRefs = useRef([]);
  const boxRef = useRef(null);

  // Reset only when the actual question content changes. Depending on the
  // questions array identity would wipe the selection on every parent
  // re-render (the parent rebuilds the array inline), which looked like
  // mouse movement deselecting the chosen option.
  const questionsSignature = questions
    .map(q => `${q?.question || ""}|${(q?.options || []).map(o => o?.label || o).join(",")}`)
    .join(";;");
  const lastSignatureRef = useRef(null);
  useEffect(() => {
    if (lastSignatureRef.current === questionsSignature) return;
    lastSignatureRef.current = questionsSignature;
    setIndex(0);
    setSelected([]);
    setDrafts([]);
    submittedRef.current = false;
    // Take keyboard focus so digit/arrow/Enter shortcuts reach the box even
    // though the chat input it replaced has unmounted.
    boxRef.current?.focus({ preventScroll: true });
  }, [questionsSignature]);

  // Global shortcut handling while pending, guarded so unrelated typing
  // (none should exist — the chat input is replaced — but permission cards
  // and other inputs may) is never intercepted.
  useEffect(() => {
    const onDocKeyDown = event => {
      const target = event.target;
      const inBox = boxRef.current?.contains(target);
      const typing = target && (target.tagName === "TEXTAREA" || target.tagName === "INPUT");
      if (!inBox && typing) return;
      if (!inBox && !["1", "2", "3", "4", "ArrowDown", "ArrowUp", "Escape"].includes(event.key)) return;
      if (inBox) return; // container handler below owns in-box keys
      if (event.key === "Escape") {
        event.preventDefault();
        skipCurrentRef.current?.();
      } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        event.preventDefault();
        const delta = event.key === "ArrowDown" ? 1 : -1;
        const cur = selectedRef.current?.[indexRef.current] ?? null;
        const next = cur == null
          ? (delta === 1 ? 0 : optionsRef.current.length - 1)
          : (cur + delta + optionsRef.current.length) % optionsRef.current.length;
        chooseRef.current?.(next);
        optionRefs.current[next]?.focus();
      } else if (event.key >= "1" && event.key <= "4") {
        const optionIndex = Number(event.key) - 1;
        if (optionIndex < optionsRef.current.length) {
          event.preventDefault();
          chooseRef.current?.(optionIndex);
          optionRefs.current[optionIndex]?.focus();
        }
      }
    };
    document.addEventListener("keydown", onDocKeyDown, true);
    return () => document.removeEventListener("keydown", onDocKeyDown, true);
  }, []);

  const current = questions[index] || questions[0];
  const options = Array.isArray(current?.options) ? current.options : [];
  const selection = selected[index] ?? null;
  const draft = drafts[index] || "";
  const isLast = index >= total - 1;

  const chooseRef = useRef(null);
  const skipCurrentRef = useRef(null);
  const selectedRef = useRef(selected);
  const indexRef = useRef(index);
  const optionsRef = useRef(options);
  selectedRef.current = selected;
  indexRef.current = index;
  optionsRef.current = options;

  const choose = (optionIndex) => {
    if (submitting || submittedRef.current) return;
    setSelected(prev => {
      const next = [...prev];
      next[index] = optionIndex;
      return next;
    });
    setDrafts(prev => {
      const next = [...prev];
      next[index] = "";
      return next;
    });
  };

  const setDraft = value => {
    if (submitting || submittedRef.current) return;
    // Typing a custom answer never clears the selected option; a non-empty
    // custom answer simply takes precedence at submit time.
    setDrafts(prev => {
      const next = [...prev];
      next[index] = value;
      return next;
    });
  };

  const answerFor = i => {
    const custom = (drafts[i] || "").trim();
    if (custom) return custom;
    const sel = selected[i];
    const label = sel != null ? questions[i]?.options?.[sel]?.label : null;
    return typeof label === "string" ? label : "";
  };

  const finish = () => {
    if (submittedRef.current || submitting) return;
    submittedRef.current = true;
    const answers = questions.map((_, i) => answerFor(i));
    onSubmitAll?.(answers);
  };

  const skipCurrent = () => {
    if (submittedRef.current || submitting) return;
    setSelected(prev => {
      const next = [...prev];
      next[index] = null;
      return next;
    });
    setDrafts(prev => {
      const next = [...prev];
      next[index] = "";
      return next;
    });
    if (isLast) {
      submittedRef.current = true;
      onSubmitAll?.(questions.map((_, i) => (i === index ? "" : answerFor(i))));
    } else {
      setIndex(index + 1);
    }
  };

  chooseRef.current = choose;
  skipCurrentRef.current = skipCurrent;

  const skipAll = () => {
    if (submittedRef.current || submitting) return;
    submittedRef.current = true;
    onSkipAll?.();
  };

  const submitCurrent = () => {
    if (submittedRef.current || submitting) return;
    if (!draft.trim() && selection == null) return;
    if (isLast) finish();
    else setIndex(index + 1);
  };

  const goBack = () => {
    if (index <= 0 || submitting) return;
    setIndex(index - 1);
  };

  const onKeyDown = event => {
    const inCustom = event.target === customRef.current;
    if (event.key === "Escape") {
      event.preventDefault();
      skipCurrent();
      return;
    }
    if (inCustom) {
      if (event.key === "Enter" && !event.shiftKey) {
        event.preventDefault();
        submitCurrent();
      }
      return;
    }
    if (event.key >= "1" && event.key <= "4") {
      const optionIndex = Number(event.key) - 1;
      if (optionIndex < options.length) {
        event.preventDefault();
        choose(optionIndex);
        optionRefs.current[optionIndex]?.focus();
      }
      return;
    }
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      if (options.length === 0) return;
      event.preventDefault();
      const delta = event.key === "ArrowDown" ? 1 : -1;
      const next = selection == null
        ? (delta === 1 ? 0 : options.length - 1)
        : (selection + delta + options.length) % options.length;
      choose(next);
      optionRefs.current[next]?.focus();
      return;
    }
    if (event.key === "Enter") {
      const active = document.activeElement;
      const onButton = active?.tagName === "BUTTON";
      if (!onButton) {
        event.preventDefault();
        submitCurrent();
      }
    }
  };

  if (!current) return null;

  const panelLabel = total > 1 ? `${index + 1} of ${total}` : "";

  return (
    <div
      ref={boxRef}
      tabIndex={-1}
      className={`vr-hitl-box ${className}`.trim()}
      role="group"
      aria-label="Question"
      data-question-index={index}
      onKeyDown={onKeyDown}
    >
      <div className="vr-hitl-head">
        <p className="vr-hitl-question">{current.question}</p>
        {panelLabel ? <span className="vr-hitl-step">{panelLabel}</span> : null}
        <button
          type="button"
          className="vr-hitl-close"
          aria-label="Dismiss question"
          title="Dismiss"
          disabled={submitting}
          onClick={skipAll}
        >
          <X size={14} aria-hidden="true" />
        </button>
      </div>
      {options.length > 0 ? (
        <div className="vr-hitl-options" role="radiogroup" aria-label="Choices">
          {options.map((option, optionIndex) => {
            const isSelected = selection === optionIndex;
            return (
              <button
                key={`${optionIndex}-${option.label}`}
                ref={el => { optionRefs.current[optionIndex] = el; }}
                type="button"
                role="radio"
                aria-checked={isSelected}
                className={isSelected ? "vr-hitl-option vr-hitl-option--selected" : "vr-hitl-option"}
                disabled={submitting}
                onClick={() => choose(optionIndex)}
              >
                <input
                  type="checkbox"
                  className="vr-hitl-checkbox"
                  checked={isSelected}
                  readOnly
                  tabIndex={-1}
                  aria-hidden="true"
                />
                <span className="vr-hitl-option-main">
                  <span className="vr-hitl-option-title">{option.label}</span>
                  {option.description ? (
                    <span className="vr-hitl-option-desc">{option.description}</span>
                  ) : null}
                </span>
                {option.recommended ? <span className="vr-hitl-badge">Recommended</span> : null}
              </button>
            );
          })}
        </div>
      ) : null}
      <div className="vr-hitl-custom">
        <span className="vr-hitl-custom-label">{options.length + 1}. Your answer</span>
        <textarea
          ref={customRef}
          className="vr-hitl-custom-input"
          value={draft}
          rows={1}
          maxLength={1000}
          placeholder="Type your own answer"
          aria-label="Type your own answer"
          disabled={submitting}
          onChange={event => setDraft(event.target.value)}
        />
      </div>
      <div className="vr-hitl-foot">
        <span className="vr-hitl-foot-left">
          {index > 0 ? (
            <button type="button" className="vr-hitl-back" disabled={submitting} onClick={goBack}>
              Back
            </button>
          ) : null}
        </span>
        <span className="vr-hitl-actions">
          <button type="button" className="vr-hitl-skip" disabled={submitting} onClick={skipCurrent}>
            Dismiss
          </button>
          <button
            type="button"
            className="vr-hitl-submit"
            disabled={submitting || submittedRef.current || (selection == null && !draft.trim())}
            onClick={submitCurrent}
          >
            {submitting ? "Sending…" : "Submit"}
          </button>
        </span>
      </div>
    </div>
  );
}
