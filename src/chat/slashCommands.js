/* The composer's slash grammar. PromptBar renders the menu and inserts the
   token; this module decides what a submitted token means. Everything here is
   pure so the rules — which are the part users complain about when they are
   wrong — can be tested without a DOM. */

export const SLASH_COMMANDS = [
  {
    key: "github",
    name: "/github",
    description: "Connect GitHub and open your repositories",
    action: "github"
  },
  {
    key: "repo",
    name: "/repo",
    description: "Pick the repository this chat works on",
    action: "repo"
  },
  {
    key: "help",
    name: "/help",
    description: "List the commands this composer understands",
    action: "help"
  }
];

const BY_ACTION = new Map(SLASH_COMMANDS.map(command => [command.action, command]));

/** URL-safe command token for a skill id ("React Dev!" -> "react-dev"). */
export function skillSlug(id) {
  const slug = String(id || "")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 40);
  return slug && /^[a-z]/.test(slug) ? slug : "";
}

function skillBySlug(skills, slug) {
  if (!Array.isArray(skills)) return null;
  return skills.find(skill => skillSlug(skill?.id) === slug) || null;
}

// Only a token at the very start of the draft is a command. "/note this" inside
// a sentence, or a path like "C:/project", stays ordinary text.
const LEADING_TOKEN = /^\/([A-Za-z][\w-]*)([\s\S]*)$/;

/* Three outcomes, and the difference between them is the whole point:
   - "none"     not a slash draft at all → send normally.
   - "command"  a known command → run its action, never send the text.
   - "literal"  "/" alone, or a name nobody recognises → the draft is kept or
                sent exactly as typed. An unknown command must not be silently
                eaten, and a bare "/" must not crash or vanish. */
export function classifySlash(rawText, skills = []) {
  const text = String(rawText ?? "");
  const trimmed = text.trimStart();
  if (!trimmed.startsWith("/")) return { kind: "none", text };

  const match = LEADING_TOKEN.exec(trimmed);
  if (!match) {
    // "/", "/ ", "/ 1 + 2": a slash with no command name after it.
    return { kind: "literal", reason: "empty", text };
  }
  const name = `/${match[1].toLowerCase()}`;
  const command = SLASH_COMMANDS.find(entry => entry.name === name);
  if (command) return { kind: "command", command, args: match[2].trim(), text };
  const skill = skillBySlug(skills, match[1].toLowerCase());
  if (skill) return { kind: "skill", skillId: skill.id, args: match[2].trim(), text };
  return { kind: "literal", reason: "unknown", text };
}

export function commandForAction(action) {
  return BY_ACTION.get(action) || null;
}

// The menu PromptBar shows when the draft starts with "/" and a name is typed.
// Built-in commands first, then every installed skill the registry reported.
export function slashMenuItems(skills = []) {
  const builtins = SLASH_COMMANDS.map(command => ({
    key: command.key,
    name: command.name,
    description: command.description
  }));
  const skillItems = (Array.isArray(skills) ? skills : [])
    .map(skill => {
      const slug = skillSlug(skill?.id);
      return slug
        ? {
            key: `skill:${skill.id}`,
            name: `/${slug}`,
            description: skill.description || skill.name || skill.id,
            action: `skill:${skill.id}`
          }
        : null;
    })
    .filter(Boolean);
  return [...builtins, ...skillItems];
}

/* /help answers in the composer notice strip, not in the transcript: the server
   stores only user and assistant turns, so a locally written "assistant" line
   would be replayed to the model as an answer it never gave. */
export function helpText() {
  return [
    ...SLASH_COMMANDS.map(command => `${command.name} ${command.description}`),
    "Any other text that starts with / is sent to the model exactly as you typed it."
  ].join(" · ");
}
