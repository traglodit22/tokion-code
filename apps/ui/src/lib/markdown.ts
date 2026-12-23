//! Pure XSS-safe Markdown AST parser. Never produces raw HTML strings.

export type InlineSpan =
  | { type: "text"; text: string }
  | { type: "bold"; text: string }
  | { type: "code"; text: string };

export type MdBlock =
  | { type: "heading"; level: 1 | 2 | 3; spans: InlineSpan[] }
  | { type: "code"; lang: string; content: string }
  | { type: "diff"; lines: string[] }
  | { type: "list"; items: InlineSpan[][] }
  | { type: "paragraph"; spans: InlineSpan[] };

export function parseInline(input: string): InlineSpan[] {
  const spans: InlineSpan[] = [];
  let buf = "";
  let i = 0;
  let inCode = false;
  let bold = false;

  const flush = () => {
    if (!buf) return;
    if (inCode) spans.push({ type: "code", text: buf });
    else if (bold) spans.push({ type: "bold", text: buf });
    else spans.push({ type: "text", text: buf });
    buf = "";
  };

  while (i < input.length) {
    const ch = input[i];
    if (ch === "`") {
      flush();
      inCode = !inCode;
      i += 1;
      continue;
    }
    if (!inCode && ch === "*" && input[i + 1] === "*") {
      flush();
      bold = !bold;
      i += 2;
      continue;
    }
    buf += ch;
    i += 1;
  }
  flush();
  return spans;
}

function isDiffLine(line: string): boolean {
  return (
    line.startsWith("diff --git ") ||
    line.startsWith("+++ ") ||
    line.startsWith("--- ") ||
    line.startsWith("@@") ||
    (line.startsWith("+") && !line.startsWith("+++")) ||
    (line.startsWith("-") && !line.startsWith("---"))
  );
}

export function parseMarkdown(text: string): MdBlock[] {
  const blocks: MdBlock[] = [];
  const rawLines = text.split(/\r?\n/);
  let i = 0;

  while (i < rawLines.length) {
    const line = rawLines[i];
    const trimmed = line.trimStart();

    if (trimmed.startsWith("```")) {
      const lang = trimmed.slice(3).trim().toLowerCase();
      const body: string[] = [];
      i += 1;
      while (i < rawLines.length && !rawLines[i].trimStart().startsWith("```")) {
        body.push(rawLines[i]);
        i += 1;
      }
      i += 1; // skip closing fence if present
      if (lang === "diff" || lang === "patch") {
        blocks.push({ type: "diff", lines: body });
      } else {
        blocks.push({ type: "code", lang, content: body.join("\n") });
      }
      continue;
    }

    if (trimmed === "") {
      i += 1;
      continue;
    }

    if (trimmed.startsWith("### ")) {
      blocks.push({ type: "heading", level: 3, spans: parseInline(trimmed.slice(4)) });
      i += 1;
      continue;
    }
    if (trimmed.startsWith("## ")) {
      blocks.push({ type: "heading", level: 2, spans: parseInline(trimmed.slice(3)) });
      i += 1;
      continue;
    }
    if (trimmed.startsWith("# ")) {
      blocks.push({ type: "heading", level: 1, spans: parseInline(trimmed.slice(2)) });
      i += 1;
      continue;
    }

    if (trimmed.startsWith("- ") || trimmed.startsWith("* ")) {
      const items: InlineSpan[][] = [];
      while (i < rawLines.length) {
        const lt = rawLines[i].trimStart();
        if (lt.startsWith("- ") || lt.startsWith("* ")) {
          items.push(parseInline(lt.slice(2)));
          i += 1;
        } else {
          break;
        }
      }
      blocks.push({ type: "list", items });
      continue;
    }

    if (isDiffLine(line)) {
      const diffLines: string[] = [];
      while (i < rawLines.length && (isDiffLine(rawLines[i]) || rawLines[i].startsWith(" "))) {
        diffLines.push(rawLines[i]);
        i += 1;
      }
      blocks.push({ type: "diff", lines: diffLines });
      continue;
    }

    const para: string[] = [line];
    i += 1;
    while (i < rawLines.length) {
      const next = rawLines[i];
      const nt = next.trimStart();
      if (
        nt === "" ||
        nt.startsWith("```") ||
        nt.startsWith("# ") ||
        nt.startsWith("## ") ||
        nt.startsWith("### ") ||
        nt.startsWith("- ") ||
        nt.startsWith("* ") ||
        isDiffLine(next)
      ) {
        break;
      }
      para.push(next);
      i += 1;
    }
    blocks.push({ type: "paragraph", spans: parseInline(para.join("\n")) });
  }

  return blocks;
}
