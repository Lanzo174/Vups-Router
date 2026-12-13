import React, { useEffect, useRef, useState } from "react";
import "./ApprovalBox.css";

/**
 * Approval Box — Codex-like dark confirmation card presented as a standalone,
 * reusable component. The caller owns placement: this component renders only
 * the card itself and reports the user's choice through callbacks.
 *
 * Props:
 * - title: heading line (default "Would you like to run the following command?")
 * - reason: one-line secondary explanation of why approval is needed
 * - command: command text shown in the command block (rendered after "$ ")
 * - options: [{ label }] — defaults to the three standard choices
 * - onSubmit(selectionIndex, instructionText): called on Submit/Enter
 * - onSkip(): called on Skip/Escape
 * - submitting: disables all controls and shows the pending label
 */
const DEFAULT_OPTIONS = [
  { label: "Yes, proceed" },
  { label: "Yes, and don't ask again for this command" },
  { label: "No, and tell the AI what to do differently" }
];

export default function ApprovalBox({
  title = "Would you like to run the following command?",
  reason = "This command needs your approval before it runs.",
  command = "npm install express",
  options = DEFAULT_OPTIONS,
  onSubmit,
  onSkip,
  submitting = false,
  className = ""
}) {
  const choices = (Array.isArray(options) && options.length > 0 ? options : DEFAULT_OPTIONS).slice(0, 3);
  const [selected, setSelected] = useState(0);
  const [instruction, setInstruction] = useState("");
  const rootRef = useRef(null);
  const rowRefs = useRef([]);
  const inputRef = useRef(null);
  const doneRef = useRef(false);

  useEffect(() => {
    doneRef.current = false;
  }, [command]);

  const choose = index => {
    if (submitting || doneRef.current) return;
    setSelected(index);
    if (index === choices.length - 1 && choices.length === 3) {
      // "tell the AI what to do differently" reveals the instruction field.
      requestAnimationFrame(() => inputRef.current?.focus());
    }
  };

  const submit = () => {
    if (submitting || doneRef.current) return;
    doneRef.current = true;
    onSubmit?.(selected, instruction.trim());
  };

  const skip = () => {
    if (submitting || doneRef.current) return;
    doneRef.current = true;
    onSkip?.();
  };

  const onKeyDown = event => {
    const inInstruction = event.target === inputRef.current;
    if (event.key === "Escape") {
      event.preventDefault();
      skip();
      return;
    }
    if (inInstruction) {
      if (event.key === "Enter" && !event.shiftKey) {
        event.preventDefault();
        if (instruction.trim()) submit();
      }
      return;
    }
    if (event.key >= "1" && event.key <= "3") {
      const index = Number(event.key) - 1;
      if (index < choices.length) {
        event.preventDefault();
        choose(index);
        rowRefs.current[index]?.focus();
      }
      return;
    }
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      const delta = event.key === "ArrowDown" ? 1 : -1;
      const next = (selected + delta + choices.length) % choices.length;
      choose(next);
      rowRefs.current[next]?.focus();
      return;
    }
    if (event.key === "Enter") {
      const active = document.activeElement;
      if (active?.tagName !== "BUTTON") {
        event.preventDefault();
        submit();
      }
    }
  };

  const showInstruction = selected === choices.length - 1 && choices.length === 3;

  return (
    <div
      ref={rootRef}
      className={`vr-approval-box ${className}`.trim()}
      role="group"
      aria-label={title}
      onKeyDown={onKeyDown}
    >
      <p className="vr-approval-title">{title}</p>
      <p className="vr-approval-reason">{reason}</p>
      <div className="vr-approval-command" aria-label={`Command: ${command}`}>
        <span className="vr-approval-command-prompt" aria-hidden="true">$</span>
        <code>{command}</code>
      </div>
      <div className="vr-approval-options" role="radiogroup" aria-label="Approval choices">
        {choices.map((option, index) => {
          const isSelected = selected === index;
          return (
            <button
              key={`${index}-${option.label}`}
              ref={el => { rowRefs.current[index] = el; }}
              type="button"
              role="radio"
              aria-checked={isSelected}
              className={isSelected ? "vr-approval-option vr-approval-option--selected" : "vr-approval-option"}
              disabled={submitting}
              onClick={() => choose(index)}
            >
              <span className="vr-approval-option-key" aria-hidden="true">{index + 1}</span>
              <span className="vr-approval-option-label">{option.label}</span>
            </button>
          );
        })}
      </div>
      {showInstruction ? (
        <textarea
          ref={inputRef}
          className="vr-approval-instruction"
          value={instruction}
          rows={2}
          maxLength={1000}
          placeholder="Tell the AI what to do differently…"
          aria-label="Instructions for the AI"
          disabled={submitting}
          onChange={event => setInstruction(event.target.value)}
        />
      ) : null}
      <div className="vr-approval-foot">
        <button
          type="button"
          className="vr-approval-skip"
          disabled={submitting}
          onClick={skip}
        >
          Skip
        </button>
        <button
          type="button"
          className="vr-approval-submit"
          disabled={submitting || (showInstruction && !instruction.trim())}
          onClick={submit}
        >
          <span>{submitting ? "Sending…" : "Submit"}</span>
          <span className="vr-approval-enter-key" aria-hidden="true">↵</span>
        </button>
      </div>
    </div>
  );
}
