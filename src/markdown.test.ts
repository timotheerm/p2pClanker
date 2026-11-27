// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import { describeTeamEvent, renderMarkdown } from "./markdown";

describe("renderMarkdown", () => {
  it("renders markdown", () => {
    expect(renderMarkdown("**hi**")).toContain("<strong>hi</strong>");
  });
  it("strips scripts and handlers from untrusted model output", () => {
    const html = renderMarkdown('<script>alert(1)</script><a href="javascript:alert(1)" onclick="x()">x</a><img src=x onerror=alert(1)>');
    expect(html).not.toContain("<script");
    expect(html).not.toContain("onclick");
    expect(html).not.toContain("javascript:");
    expect(html).not.toContain("<img");
  });
});

describe("describeTeamEvent", () => {
  it("names who is doing what", () => {
    expect(describeTeamEvent({ type: "elected", coordinator: "tim", workers: ["alice"] })).toBe("tim coordinates, helped by alice");
    expect(describeTeamEvent({ type: "subtask_done", index: 0, worker: "bob", tokens: 3 })).toBe("Subtask 1 done by bob");
  });
});
