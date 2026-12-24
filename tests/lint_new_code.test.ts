import { describe, expect, test } from "bun:test";
import { baseRevision, checkBranch, findViolations, type Git, type Rule } from "../scripts/lint-new-code";

const rules = (source: string, path = "src/a.rs") => findViolations(path, source).map((found) => found.rule);
const rust = (body: string) => `fn run() {\n${body}\n}`;

const examples: [string, Rule, string, string, string][] = [
  ["rust while", "unbounded-loop", "src/a.rs", rust("while busy() {}"), rust("for _ in 0..attempts {}")],
  ["rust while let", "unbounded-loop", "src/a.rs", rust("while let Some(x) = q.pop() {}"), rust("if let Some(x) = q.pop() {}")],
  ["rust loop", "unbounded-loop", "src/a.rs", rust("loop { tick(); }"), rust("// loop\nlet s = r#\"loop {\"#; let c = '\"';")],
  ["js while", "unbounded-loop", "src/web/assets/a.js", "while (a) b();", "for (const x of xs) b(x); const s = `while ${`do`}`; /while/.test(s);"],
  ["js do", "unbounded-loop", "src/web/assets/a.js", "do { b(); } while (a);", "const o = { do: 1 }; o.while = o.do;"],
  ["rust nested", "nested-loop", "src/a.rs", rust("for a in x { for b in a {} }"), rust("for a in x {}\nfor b in y {}")],
  ["rust impl for", "nested-loop", "src/a.rs", rust("for a in x { map(|b| { for c in b {} }); }"), "impl Run for Job { fn run(&self) { for a in self.0 {} } }"],
  ["js nested", "nested-loop", "src/web/assets/a.js", "for (const a of x) for (const b of a) c(b);", "for (const a of x) c(a);\nfor (const b of y) c(b);"],
  ["rust duration", "hardcoded-limit", "src/a.rs", rust("wait(Duration::from_secs(5 * 60));"), rust("wait(Duration::from_secs(config.secs)); wait(Duration::from_millis(0));")],
  ["rust const", "hardcoded-limit", "src/a.rs", "const MAX_ROWS: usize = 500;", "const DEFAULT_MAX_ROWS: usize = 500;\nconst COLUMNS: usize = 3;"],
  ["rust default", "hardcoded-limit", "src/a.rs", "fn wait() -> Duration { Duration::from_secs(5) }", "fn default_wait() -> Duration { Duration::from_secs(5) }"],
  ["js callback", "nested-loop", "src/web/assets/a.js", "for (const a of x) { if (a) { for (const b of a) c(b); } }", "for (const a of x) { a.on(() => { for (const b of y) c(b); }); }"],
  ["js method", "nested-loop", "src/web/assets/a.js", "for (const a of x) { switch (a) { case 1: for (const b of a) c(b); } }", "for (const a of x) { add({ run(v) { for (const b of v) c(b); } }); }"],
  ["camel case", "hardcoded-limit", "src/web/assets/a.js", "const timeoutMs = 500;", "const maximize = 2; let attempts = 0;"],
  ["rust let", "hardcoded-limit", "src/a.rs", rust("let max_retries = 3;"), rust("let mut attempts = 1; let ms_per_second = 1000;")],
  ["rust Default", "hardcoded-limit", "src/a.rs", "fn defaulted() -> Duration { Duration::from_secs(5) }", "impl Default for W { fn default() -> Self { W(Duration::from_secs(5)) } }"],
  ["js timer", "hardcoded-limit", "src/web/assets/a.js", "setTimeout(() => poll(1), 2000);", "setTimeout(poll, state.ms); setTimeout(() => f(1), 0);"],
  ["js abort", "hardcoded-limit", "src/web/assets/a.js", "fetch(u, { signal: AbortSignal.timeout(30000) });", "fetch(u, { signal: AbortSignal.timeout(limit) });"],
  ["js const", "hardcoded-limit", "src/web/assets/a.js", "const LIST_MS = 2_000;", "const columns = 3;"],
];

describe("rules", () => {
  test.each(examples)("%s", (_, rule, path, bad, good) => {
    expect(rules(bad, path)).toContain(rule);
    expect(rules(good, path)).not.toContain(rule);
  });

  test("test code may hardcode limits", () => {
    const limit = "const MAX_ROWS: usize = 500;";
    expect(rules(`#[cfg(test)]\nmod tests { ${limit} }`)).toEqual([]);
    expect(rules(limit, "src/web/conversation_tests.rs")).toEqual([]);
    expect(rules(limit, "src/multiplexer/test_support.rs")).toEqual([]);
    expect(rules(`#[cfg(not(test))]\n${limit}`)).toEqual(["hardcoded-limit"]);
  });

  test("an allow comment needs the rule and a reason", () => {
    const loop = (comment: string) => rust(`${comment}\nloop {}`);
    expect(rules(loop("// lint-allow(unbounded-loop): the daemon runs until killed"))).toEqual([]);
    expect(rules(rust("loop { // lint-allow(unbounded-loop): event loop\n}"))).toEqual([]);
    expect(rules(loop("// lint-allow(unbounded-loop):"))).toEqual(["unbounded-loop"]);
    expect(rules(loop("// lint-allow(nested-loop): wrong rule"))).toEqual(["unbounded-loop"]);
  });
});

function fakeGit(replies: Record<string, string>, calls: string[] = []): Git {
  return (args) => {
    calls.push(args.join(" "));
    return replies[args[0]] ?? "";
  };
}

describe("branch", () => {
  const old = rust("loop {}");
  const run = (head: string, status = "M\0src/a.rs\0") =>
    checkBranch(fakeGit({ diff: status, show: old }), () => head, "base").map((found) => found.line);

  test("loops already in the base pass, even when moved or re-indented", () => {
    expect(run(`// header\n${rust("    loop {}")}`)).toEqual([]);
    expect(run(old, "R090\0src/b.rs\0src/a.rs\0")).toEqual([]);
  });

  test("an added loop fails, also next to an identical old one", () => {
    expect(run(`${old}\nfn other() {\nloop {}\n}`)).toEqual([5]);
    expect(run(old, "A\0src/a.rs\0")).toEqual([2]);
  });

  test("untracked files are checked", () => {
    const git = fakeGit({ "ls-files": "src/new.rs\0" });
    expect(checkBranch(git, () => old, "base")).toHaveLength(1);
  });

  test("CI fetches the base of its shallow checkout", () => {
    const calls: string[] = [];
    baseRevision(fakeGit({}, calls), { GITHUB_ACTIONS: "true", GITHUB_SHA: "abc" });
    expect(calls).toEqual(["fetch --quiet --no-tags --depth=2 origin abc", "rev-parse HEAD^1"]);
  });

  test("locally the base is where the branch left origin/main", () => {
    const calls: string[] = [];
    baseRevision(fakeGit({ "for-each-ref": "refs/remotes/origin/main\n" }, calls), {});
    expect(calls.at(-1)).toBe("merge-base HEAD origin/main");
  });
});
