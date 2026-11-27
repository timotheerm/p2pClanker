// Model output is untrusted: render Markdown, then sanitize before it touches the DOM.
import DOMPurify from "dompurify";
import { marked } from "marked";

marked.setOptions({ gfm: true, breaks: true });

export function renderMarkdown(text: string): string {
  const html = marked.parse(text, { async: false }) as string;
  return DOMPurify.sanitize(html, {
    FORBID_TAGS: ["style", "iframe", "form", "input", "img", "video", "audio", "object", "embed"],
    FORBID_ATTR: ["style", "onerror", "onclick", "onload"],
  });
}

/** Human summary of a team event for the progress line under a reply. */
export function describeTeamEvent(e: import("./api").TeamEvent): string {
  switch (e.type) {
    case "elected":
      return e.workers.length
        ? `${e.coordinator} coordinates, helped by ${e.workers.join(", ")}`
        : `${e.coordinator} is answering`;
    case "planning":
      return `${e.by} is planning…`;
    case "planned":
      return e.subtasks ? `Split into ${e.subtasks} subtasks` : "Simple question, answering directly";
    case "subtask_started":
      return `Subtask ${e.index + 1} → ${e.worker}`;
    case "subtask_retry":
      return `Subtask ${e.index + 1} retried (${e.worker}: ${e.reason})`;
    case "subtask_done":
      return `Subtask ${e.index + 1} done by ${e.worker}`;
    case "merging":
      return `${e.by} is writing the final answer…`;
    case "coordinator_failover":
      return `${e.from} dropped, ${e.to} took over`;
  }
}
