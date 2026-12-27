export class UnpairedError extends Error {}

export class ActionError extends Error {
  constructor(message, status) {
    super(message);
    this.status = status;
  }
}

export async function postAgent(pane, action, payload, timeoutMs) {
  const response = await fetch(`/api/agents/${encodeURIComponent(pane)}/${action}`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(payload),
    signal: AbortSignal.timeout(timeoutMs),
  });
  if (response.status === 401) throw new UnpairedError();
  const body = await response.json().catch(() => ({}));
  if (!response.ok) throw new ActionError(body.error ?? response.statusText, response.status);
  return body;
}
