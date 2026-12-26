#!/usr/bin/env bun
// Fails on loops, nested loops and hardcoded limits that the branch adds.
// Allow one with a comment on the line or above it: // lint-allow(<rule>): <reason>
import { existsSync, readFileSync } from "node:fs";

export type Rule = "unbounded-loop" | "nested-loop" | "hardcoded-limit";
export type Language = "rust" | "js";
export type Finding = { path: string; line: number; rule: Rule; text: string; scope: string };
export type Git = (args: string[]) => string;

type Token = { text: string; line: number; kind: "word" | "number" | "punct" | "literal" };
type Lexed = { tokens: Token[]; comments: Map<number, string> };
type Range = { start: number; end: number };

const COMMON = [
  ["comment", /\/\/[^\n]*/y],
  ["space", /\s+/y],
  ["word", /(?:r#)?[\p{L}_$][\p{L}\p{N}_$]*/uy],
  ["number", /\d\w*(?:\.\d\w*)?/y],
] as const;
const RUST = [
  ["literal", /[bc]?r(#*)"[\s\S]*?"\1/y],
  ["literal", /[bc]?"(?:\\[\s\S]|[^"\\])*"/y],
  ["literal", /b?'(?:\\[^'\n]+|[^\\'\n])'/y],
  ["literal", /'\w+/y],
] as const;
const JS = [["literal", /"(?:\\[\s\S]|[^"\\\n])*"|'(?:\\[\s\S]|[^'\\\n])*'/y]] as const;
const JS_REGEX = /\/(?![*/])(?:\\.|\[(?:\\.|[^\]\\\n])*\]|[^/\\[\n])+\/\w*/y;
const TEMPLATE_TEXT = /(?:\\[\s\S]|\$(?!\{)|[^`\\$])*(`|\$\{)/y;
const BEFORE_REGEX = /^(?:return|typeof|case|of|in|delete|void|throw|new|yield|await|else|do|[^\w$)\]}])$/;

function matchAt(pattern: RegExp, source: string, at: number): string | undefined {
  pattern.lastIndex = at;
  return pattern.exec(source)?.[0];
}

function blockCommentEnd(source: string, at: number, nests: boolean): number {
  let depth = 0;
  for (const mark of source.slice(at).matchAll(/\/\*|\*\//g)) {
    depth += mark[0] === "*/" ? -1 : nests || depth === 0 ? 1 : 0;
    if (depth === 0) return at + mark.index + 2;
  }
  return source.length;
}

export function lex(source: string, language: Language): Lexed {
  const tokens: Token[] = [];
  const comments = new Map<number, string>();
  const braces: boolean[] = []; // true: this brace closes a template `${`
  const patterns = [...(language === "rust" ? RUST : JS), ...COMMON];
  let line = 1;
  let previous = "(";

  const template = (from: number): string => {
    const text = matchAt(TEMPLATE_TEXT, source, from) ?? source.slice(from);
    if (text.endsWith("${")) braces.push(true);
    return text;
  };

  const read = (at: number): [string, string] => {
    if (source.startsWith("/*", at)) return ["comment", source.slice(at, blockCommentEnd(source, at, language === "rust"))];
    if (language === "js" && source[at] === "`") return ["literal", "`" + template(at + 1)];
    if (language === "js" && source[at] === "}" && braces.at(-1)) {
      braces.pop();
      return ["literal", "}" + template(at + 1)];
    }
    if (language === "js" && BEFORE_REGEX.test(previous)) {
      const regex = matchAt(JS_REGEX, source, at);
      if (regex) return ["literal", regex];
    }
    for (const [kind, pattern] of patterns) {
      const text = matchAt(pattern, source, at);
      if (text) return [kind, text];
    }
    return ["punct", source[at]];
  };

  for (let at = 0; at < source.length; ) {
    const [kind, text] = read(at);
    if (kind === "comment") comments.set(line, (comments.get(line) ?? "") + text);
    else if (kind !== "space") {
      if (language === "js" && (text === "{" || text === "}")) text === "{" ? braces.push(false) : braces.pop();
      tokens.push({ text, line, kind: kind as Token["kind"] });
      previous = text.endsWith("${") ? "{" : kind === "literal" ? "literal" : text;
    }
    line += text.split("\n").length - 1;
    at += text.length;
  }
  return { tokens, comments };
}

/** Index of the closing bracket for each opening one. */
function pairs(tokens: Token[]): Map<number, number> {
  const open: number[] = [];
  const result = new Map<number, number>();
  tokens.forEach(({ text }, index) => {
    if (text === "{" || text === "(" || text === "[") open.push(index);
    if (text === "}" || text === ")" || text === "]") result.set(open.pop() ?? -1, index);
  });
  return result;
}

/** First token from `from` that is one of `wanted`, skipping bracketed groups. */
function seek(tokens: Token[], ends: Map<number, number>, from: number, wanted: string[]): number {
  for (let index = from; index < tokens.length; index++) {
    const { text } = tokens[index];
    if (wanted.includes(text)) return index;
    if (text === "}" || text === ")" || text === "]") return -1;
    index = ends.get(index) ?? index;
  }
  return -1;
}

function rustBody(tokens: Token[], ends: Map<number, number>, at: number): Range | undefined {
  const keyword = tokens[at].text;
  let from = at + 1;
  if (keyword === "for") from = tokens[from]?.text === "<" ? -1 : seek(tokens, ends, from, ["in", "{", ";"]);
  if (keyword === "for" && tokens[from]?.text !== "in") return undefined;
  if (keyword === "while" && tokens[from]?.text === "let") from = seek(tokens, ends, from, ["="]);
  const open = seek(tokens, ends, from, ["{"]);
  return open < 0 ? undefined : { start: open, end: ends.get(open) ?? tokens.length };
}

function jsBody(tokens: Token[], ends: Map<number, number>, at: number): Range | undefined {
  if (tokens[at - 1]?.text === "." || tokens[at + 1]?.text === ":") return undefined;
  let start = at + 1;
  if (tokens[at].text !== "do") {
    const header = tokens[start]?.text === "await" ? start + 1 : start;
    if (tokens[header]?.text !== "(") return undefined;
    start = (ends.get(header) ?? tokens.length) + 1;
  }
  if (tokens[start]?.text === "{") return { start, end: ends.get(start) ?? tokens.length };
  const stop = seek(tokens, ends, start, [";", "{"]);
  return { start, end: stop < 0 ? tokens.length : (ends.get(stop) ?? stop) };
}

type Body = Range & { name: string };

function rustFunctions(tokens: Token[], ends: Map<number, number>): Body[] {
  return tokens.flatMap((token, at) => {
    if (token.text !== "fn") return [];
    const open = seek(tokens, ends, at + 1, ["{", ";"]);
    if (tokens[open]?.text !== "{") return [];
    const name = tokens[at + 1].kind === "word" ? tokens[at + 1].text : "";
    return [{ start: open, end: ends.get(open) ?? tokens.length, name }];
  });
}

const CONTROL = /^(?:if|for|while|switch|catch|await)$/;

/** Bodies of functions, methods and arrows: a `{` after `=>` or after a parameter list. */
function jsFunctions(tokens: Token[], ends: Map<number, number>): Body[] {
  const openers = new Map([...ends].map(([open, close]) => [close, open]));
  return tokens.flatMap((token, at) => {
    if (token.text !== "{") return [];
    const before = tokens[at - 1]?.text;
    const arrow = before === ">" && tokens[at - 2]?.text === "=";
    const head = tokens[(openers.get(at - 1) ?? 0) - 1];
    if (!arrow && (before !== ")" || CONTROL.test(head?.text ?? ""))) return [];
    const name = !arrow && head?.kind === "word" && head.text !== "function" ? head.text : "";
    return [{ start: at, end: ends.get(at) ?? tokens.length, name }];
  });
}

/** Items under `#[test]` or `#[cfg(test)]`. */
function testRanges(tokens: Token[], ends: Map<number, number>): Range[] {
  return tokens.flatMap((token, at) => {
    if (token.text !== "#" || tokens[at + 1]?.text !== "[") return [];
    const close = ends.get(at + 1) ?? at + 1;
    const words = tokens.slice(at + 2, close).map((inner) => inner.text);
    if (!words.includes("test") || words.includes("not")) return [];
    const open = seek(tokens, ends, close + 1, ["{", ";"]);
    return [{ start: at, end: ends.get(open) ?? open }];
  });
}

const DURATION = /^from_(?:nanos|micros|millis|secs|secs_f32|secs_f64|mins|hours|days)$/;
const LIMIT_NAME = /(?:^|_)(?:TIMEOUT|LIMIT|MAX|INTERVAL|DELAY|RETRIES|ATTEMPTS|TTL|DEADLINE|POLL)(?:_|$)|_(?:MS|SECS)$/;

/** A number, or numbers multiplied together, other than zero. */
function isLiteral(tokens: Token[]): boolean {
  return (
    tokens.length > 0 &&
    tokens.every((token) => token.kind === "number" || token.text === "*" || token.text === ".") &&
    tokens.some((token) => token.kind === "number" && /[1-9]/.test(token.text))
  );
}

/** The last argument of the call whose `(` is at `open`. */
function lastArgument(tokens: Token[], ends: Map<number, number>, open: number): Token[] {
  const close = ends.get(open) ?? open;
  let start = open + 1;
  for (let index = open + 1; index < close; index++) {
    if (tokens[index].text === "," && index < close - 1) start = index + 1;
    index = ends.get(index) ?? index;
  }
  return tokens.slice(start, tokens[close - 1]?.text === "," ? close - 1 : close);
}

function isHardcodedLimit(tokens: Token[], ends: Map<number, number>, at: number, language: Language): boolean {
  const { text } = tokens[at];
  if (/^(?:const|static|let|var)$/.test(text)) {
    const name = tokens[at + 1]?.text ?? "";
    const words = name.replace(/([a-z0-9])([A-Z])/g, "$1_$2").toUpperCase();
    if (!LIMIT_NAME.test(words) || words.startsWith("DEFAULT_")) return false;
    const equals = seek(tokens, ends, at + 2, ["=", ";"]);
    const end = seek(tokens, ends, equals + 1, [";"]);
    return tokens[equals]?.text === "=" && isLiteral(tokens.slice(equals + 1, end < 0 ? undefined : end));
  }
  if (tokens[at + 1]?.text !== "(") return false;
  const timer =
    language === "rust"
      ? DURATION.test(text) && tokens[at - 3]?.text === "Duration"
      : /^set(?:Timeout|Interval)$/.test(text) || (text === "timeout" && tokens[at - 2]?.text === "AbortSignal");
  return timer && isLiteral(lastArgument(tokens, ends, at + 1));
}

function isAllowed(rule: Rule, line: number, lines: string[], comments: Map<number, string>): boolean {
  const marker = new RegExp(`lint-allow\\([^)]*\\b${rule}\\b[^)]*\\):\\s*\\w`);
  let first = line;
  for (; first > 1 && /^\s*(?:\/\/|\/\*|\*|#\[)/.test(lines[first - 2]); first--);
  return Array.from({ length: line - first + 1 }, (_, index) => first + index).some((n) => marker.test(comments.get(n) ?? ""));
}

export function findViolations(path: string, source: string): Finding[] {
  const language: Language = path.endsWith(".rs") ? "rust" : "js";
  const { tokens, comments } = lex(source, language);
  const lines = source.split("\n");
  const ends = pairs(tokens);
  const keywords = language === "rust" ? ["for", "while", "loop"] : ["for", "while", "do"];
  const body = language === "rust" ? rustBody : jsBody;
  const fns = (language === "rust" ? rustFunctions : jsFunctions)(tokens, ends);
  const tests = language === "rust" ? testRanges(tokens, ends) : [];
  const testFile = /(?:^|\/)(?:tests?(?:\/|\.rs$)|test_support\.rs$)|_tests?\.rs$/.test(path);
  const loops: (Range & { at: number })[] = [];
  const found = new Map<string, Finding>();

  const report = (rule: Rule, at: number) => {
    const { line } = tokens[at];
    if (isAllowed(rule, line, lines, comments)) return;
    const scope = fns.findLast((fn) => fn.name && fn.start < at && at < fn.end)?.name ?? "";
    found.set(`${rule}:${line}`, { path, line, rule, scope, text: lines[line - 1].trim().replace(/\s+/g, " ") });
  };

  const doTails = new Set<number>();
  tokens.forEach((token, at) => {
    const range = keywords.includes(token.text) && !doTails.has(at) ? body(tokens, ends, at) : undefined;
    if (range) {
      if (token.text === "do") doTails.add(range.end + 1);
      if (token.text !== "for") report("unbounded-loop", at);
      const enclosed = loops.some(
        (outer) => outer.start <= at && at <= outer.end && !fns.some((fn) => fn.start > outer.start && fn.start < at && at < fn.end),
      );
      if (enclosed) report("nested-loop", at);
      loops.push({ ...range, at });
    }
    const inTest = testFile || tests.some((test) => test.start <= at && at <= test.end);
    const inDefault = fns.some((fn) => /^default(?:_|$)/.test(fn.name) && fn.start < at && at < fn.end);
    if (!inTest && !inDefault && isHardcodedLimit(tokens, ends, at, language)) report("hardcoded-limit", at);
  });
  return [...found.values()];
}

/** Violations in `head` that `base` did not already have, matched by rule, function and line text. */
export function newViolations(base: Finding[], head: Finding[]): Finding[] {
  const key = (finding: Finding) => [finding.rule, finding.scope, finding.text].join("\0");
  const old = new Map<string, number>();
  for (const finding of base) old.set(key(finding), (old.get(key(finding)) ?? 0) + 1);
  return head.filter((finding) => {
    const left = old.get(key(finding)) ?? 0;
    old.set(key(finding), left - 1);
    return left <= 0;
  });
}

export function baseRevision(git: Git, env: Record<string, string | undefined>): string {
  // CI checks out one commit; its first parent is the base of the pull request or push.
  if (env.GITHUB_ACTIONS && env.GITHUB_SHA) {
    git(["fetch", "--quiet", "--no-tags", "--depth=2", "origin", env.GITHUB_SHA]);
    return git(["rev-parse", "HEAD^1"]).trim();
  }
  const main = git(["for-each-ref", "--format=%(refname)", "refs/remotes/origin/main", "refs/heads/main"]);
  const ref = main.includes("refs/remotes/origin/main") ? "origin/main" : "main";
  return git(["merge-base", "HEAD", ref]).trim();
}

const CHECKED = ["src/*.rs", "src/web/assets/*.js"];

export function checkBranch(git: Git, read: (path: string) => string, base: string): Finding[] {
  const fields = git(["diff", "--name-status", "-z", "-M", base, "--", ...CHECKED]).split("\0");
  const before: Finding[] = [];
  const after: Finding[] = [];
  const changed = fields.values();
  for (const status of changed) {
    if (!status) continue;
    const from: string = changed.next().value!;
    const to: string = /^[RC]/.test(status) ? changed.next().value! : from;
    if (!/^[AC]/.test(status)) before.push(...findViolations(from, git(["show", `${base}:${from}`])));
    if (status !== "D") after.push(...findViolations(to, read(to)));
  }
  const untracked = git(["ls-files", "--others", "--exclude-standard", "-z", "--", ...CHECKED]).split("\0");
  for (const path of untracked.filter(Boolean)) after.push(...findViolations(path, read(path)));
  return newViolations(before, after);
}

const ADVICE: Record<Rule, string> = {
  "unbounded-loop": "use a bounded `for` or an iterator",
  "nested-loop": "move the inner loop into its own function",
  "hardcoded-limit": "read it from config, with the default there",
};

if (import.meta.main) {
  const git: Git = (args) => {
    const run = Bun.spawnSync(["git", ...args]);
    if (run.exitCode !== 0) throw new Error(`git ${args.join(" ")}: ${run.stderr}`);
    return run.stdout.toString();
  };
  process.chdir(git(["rev-parse", "--show-toplevel"]).trim());
  const read = (path: string) => (existsSync(path) ? readFileSync(path, "utf8") : "");
  const findings = checkBranch(git, read, baseRevision(git, process.env));
  for (const { path, line, rule, text } of findings) {
    console.error(`${path}:${line}: [${rule}] ${text}\n  ${ADVICE[rule]}, or add: // lint-allow(${rule}): <reason>`);
  }
  process.exit(findings.length > 0 ? 1 : 0);
}
