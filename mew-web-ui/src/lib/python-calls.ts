/** Static reading of a Python cell, for the collapsed row.
 *
 *  Nested call events only exist after the cell has run, so the collapsed line
 *  would say nothing while it is in flight. The source names the tools it is
 *  about to use, and their first argument, which is enough to describe it. */
export interface PythonCall {
  name: string;
  target: string;
}

const CALL_PATTERN = /tools\.([a-z_]+)\s*\(/g;
const STRING_PATTERN = /(['"])(?:\\.|(?!\1).)*\1/g;
const TARGET_KEYS = /["'](path|file_path|file|pattern|command|url|query)["']\s*:\s*["']([^"']*)["']/;
const FIRST_QUOTED = /["']([^"']+)["']/;

/** Ranges of string literals, so `"tools.read()"` in a message is not a call. */
function stringRanges(source: string): [number, number][] {
  const ranges: [number, number][] = [];
  for (const match of source.matchAll(STRING_PATTERN)) {
    if (match.index !== undefined) ranges.push([match.index, match.index + match[0].length]);
  }
  return ranges;
}

/** Extract the call argument slice up to its matching closing paren (capped). */
function argumentSlice(rest: string): string {
  let depth = 1;
  let quote: string | null = null;
  const limit = Math.min(rest.length, 400);
  for (let i = 0; i < limit; i++) {
    const ch = rest[i]!;
    if (quote) {
      if (ch === "\\") i++;
      else if (ch === quote) quote = null;
      continue;
    }
    if (ch === "'" || ch === '"') {
      quote = ch;
    } else if (ch === "(") {
      depth++;
    } else if (ch === ")") {
      depth--;
      if (depth === 0) return rest.slice(0, i);
    }
  }
  return rest.slice(0, limit);
}

/** The first argument of a call, favouring a path-like key across lines. */
function firstArgument(rest: string): string {
  const argument = argumentSlice(rest);
  const keyed = argument.match(TARGET_KEYS);
  if (keyed?.[2]) return keyed[2];
  return argument.match(FIRST_QUOTED)?.[1] ?? "";
}

export function parsePythonCalls(source: string): PythonCall[] {
  const calls: PythonCall[] = [];
  const ranges = stringRanges(source);
  for (const match of source.matchAll(CALL_PATTERN)) {
    const rawName = match[1];
    const index = match.index ?? 0;
    if (!rawName) continue;
    if (ranges.some(([start, end]) => index >= start && index < end)) continue;
    const afterParen = source.slice(index + match[0].length);
    let name = rawName;
    let target = "";
    if (rawName === "call") {
      const slice = argumentSlice(afterParen);
      const dynamic = slice.match(/^\s*["']([^"']+)["']\s*(?:,([\s\S]*))?$/);
      if (!dynamic?.[1]) continue;
      name = dynamic[1];
      target = dynamic[2] ? firstArgument(dynamic[2] + ")") : "";
    } else {
      target = firstArgument(afterParen);
    }
    if (!calls.some((call) => call.name === name && call.target === target)) {
      calls.push({ name, target });
    }
  }
  return calls;
}

/** `grep "desktop-electron", read AGENTS.md` - what the cell will touch. */
export function describePythonCalls(calls: PythonCall[]): string {
  return calls
    .slice(0, 3)
    .map((call) => (call.target ? `${call.name} ${call.target}` : call.name))
    .join(", ");
}
