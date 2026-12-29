import { formatElapsed, line } from "./format.js";

const NOT_RUNNING = "No chat is running. It opens in your home folder and asks before it runs commands.";

export const startPanel = ({ starting, failure, idleHint = NOT_RUNNING }) => {
  if (starting) return { label: "Starting...", disabled: true, hint: "You can type as soon as it is ready.", error: "" };
  if (failure) return { label: "Try again", disabled: false, hint: "", error: failure };
  return { label: "Start chat", disabled: false, hint: idleHint, error: "" };
};

export const newChatWarning = (working, harness) =>
  [working && "The reply in progress will stop.", `This chat stays in ${harness}'s own history.`]
    .filter(Boolean)
    .join(" ");

export const chatMeta = (status, chat, askedAt, now = Date.now()) =>
  [status, chat.elapsed_secs === null ? null : formatElapsed(chat.elapsed_secs + Math.floor((now - askedAt) / 1000))]
    .filter(Boolean)
    .join(" · ");

export const renderStartPanel = (container, { isKnown, starting, failure, onStart, id = "chat-start", idleHint }) => {
  if (!isKnown) return container.replaceChildren();
  const panel = startPanel({ starting, failure, idleHint });
  const button = line("button", "", panel.label);
  button.id = id;
  button.type = "button";
  button.disabled = panel.disabled;
  button.addEventListener("click", onStart);
  const error = line("p", "error", panel.error);
  error.setAttribute("role", "alert");
  container.replaceChildren(button, ...[panel.hint && line("p", "muted", panel.hint), panel.error && error].filter(Boolean));
};
