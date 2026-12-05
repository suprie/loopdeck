import argparse
import io
import json
import re
import subprocess
import sys
import tokenize
from collections import Counter
from functools import cache
from pathlib import Path

import tree_sitter_bash
import tree_sitter_javascript
import tree_sitter_rust
import tree_sitter_typescript
from pygments.lexers import get_lexer_by_name
from pygments.token import Comment
from tree_sitter import Language, Parser

ROOT = Path(__file__).resolve().parent.parent
SCOPE = (
    "src", "src-tauri/src", "src-tauri/tests", "src-tauri/build.rs",
    "src-tauri/Cargo.toml", "src-tauri/capabilities", "src-tauri/tauri.conf.json",
    "scripts", "templates/hooks", "tests", "website", ".github/workflows",
    "index.html", "vite.config.ts", "tsconfig.json", "tsconfig.node.json", "Makefile",
)
EXCLUDED = (Path("src/types/generated"), Path("src-tauri/tests/fixtures"))

GRAMMARS = {
    ".cjs": tree_sitter_javascript.language,
    ".mjs": tree_sitter_javascript.language,
    ".js": tree_sitter_javascript.language,
    ".rs": tree_sitter_rust.language,
    ".sh": tree_sitter_bash.language,
    ".cts": tree_sitter_typescript.language_typescript,
    ".mts": tree_sitter_typescript.language_typescript,
    ".ts": tree_sitter_typescript.language_typescript,
    ".tsx": tree_sitter_typescript.language_tsx,
}
LEXERS = {
    ".css": "css", ".html": "html", ".json": "json",
    ".toml": "toml", ".yaml": "yaml", ".yml": "yaml", "Makefile": "make",
}
SCRIPT_SUFFIXES = {".py", ".sh", ".cjs", ".js", ".mjs", ".cts", ".mts", ".ts", ".tsx"}


@cache
def parser(suffix):
    return Parser(Language(GRAMMARS[suffix]()))


@cache
def lexer(alias):
    return get_lexer_by_name(alias)


def syntax_comments(suffix, source):
    pending = [parser(suffix).parse(source).root_node]
    while pending:
        node = pending.pop()
        if node.type in {"comment", "line_comment", "block_comment", "hash_bang_line", "shebang"}:
            yield node.start_byte, node.end_byte
        else:
            pending.extend(reversed(node.named_children))


def python_comments(source):
    lines = source.splitlines(keepends=True)
    offsets = [0]
    for line in lines:
        offsets.append(offsets[-1] + len(line))
    encoding, _ = tokenize.detect_encoding(io.BytesIO(source).readline)
    codec = encoding.removesuffix("-sig")
    for token in tokenize.tokenize(io.BytesIO(source).readline):
        if token.type == tokenize.COMMENT:
            row, column = token.start
            line = lines[row - 1]
            prefix = line.decode(encoding if row == 1 else codec)[:column]
            bom = 3 if row == 1 and encoding == "utf-8-sig" else 0
            start = offsets[row - 1] + bom + len(prefix.encode(codec))
            yield start, start + len(token.string.encode(codec))


def config_comments(alias, source):
    text = source.decode()
    previous = offset = 0
    for index, token, value in lexer(alias).get_tokens_unprocessed(text):
        offset += len(text[previous:index].encode())
        previous = index
        if token not in Comment:
            continue
        if alias in {"css", "html"} and not value.startswith(("/*", "<!--", "//")):
            continue
        yield offset, offset + len(value.encode())


def comment_ranges(path, source):
    if path.suffix in GRAMMARS:
        return syntax_comments(path.suffix, source)
    if path.suffix == ".py":
        return python_comments(source)
    alias = LEXERS.get(path.name, LEXERS.get(path.suffix))
    return config_comments(alias, source) if alias else ()


def comments(path, source):
    for start, end in comment_ranges(path, source):
        raw = source[start:end].rstrip(b"\r\n")
        if raw:
            yield start, start + len(raw), raw


def git(*args, check=True):
    return subprocess.run(
        ["git", *args], check=check, cwd=ROOT, capture_output=True,
    )


def git_paths(*args):
    return {Path(name) for name in git(*args, "-z", "--", *SCOPE).stdout.decode().split("\0") if name}


def eligible(path):
    full_path = ROOT / path
    return (
        path.suffix in GRAMMARS or path.suffix in LEXERS
        or path.suffix == ".py" or path.name in LEXERS
    ) and (
        not any(path.is_relative_to(prefix) for prefix in EXCLUDED)
        and full_path.is_file() and not full_path.is_symlink()
    )


def inventory():
    records = []
    for path in sorted(git_paths("ls-files", "--cached")):
        if not eligible(path):
            continue
        source = (ROOT / path).read_bytes()
        ranges = list(comments(path, source))
        if not ranges:
            continue
        masked = bytearray(source)
        for start, end, raw in reversed(ranges):
            masked[start:end] = re.sub(rb"[^\r\n]", b" ", raw)
        remaining_lines = masked.split(b"\n")
        for start, _, raw in ranges:
            first = source.count(b"\n", 0, start) + 1
            last = first + raw.count(b"\n")
            records.append({
                "path": path.as_posix(),
                "start_line": first,
                "end_line": last,
                "comment_only_lines": [n for n in range(first, last + 1) if not remaining_lines[n - 1].strip()],
                "text": raw.decode("utf-8", errors="replace"),
            })
    print(json.dumps(records, indent=2, ensure_ascii=False))


def default_base():
    result = git("merge-base", "HEAD", "origin/main", check=False)
    return result.stdout.decode().strip() if result.returncode == 0 else "HEAD"


def check_comments(revision):
    base = git("rev-parse", "--verify", f"{revision}^{{commit}}", check=False)
    if base.returncode:
        print(f"Cannot resolve comment lint base {revision!r}. Fetch it or pass --base.", file=sys.stderr)
        return 2
    base = base.stdout.decode().strip()
    untracked = git_paths("ls-files", "--others", "--exclude-standard")
    changed = git_paths("diff", "--name-only", "--no-renames", "--diff-filter=MT", base)
    added = git_paths("diff", "--name-only", "--no-renames", "--diff-filter=A", base)
    count = 0
    for path in sorted(changed | added | untracked):
        if not eligible(path):
            continue
        current = (ROOT / path).read_bytes()
        if not (entries := list(comments(path, current))):
            continue
        old = git("show", f"{base}:{path.as_posix()}").stdout if path in changed else b""
        allowed = Counter(raw for _, _, raw in comments(path, old))
        for start, _, raw in entries:
            if start == 0 and raw.startswith(b"#!") and path.suffix in SCRIPT_SUFFIXES:
                continue
            if allowed[raw]:
                allowed[raw] -= 1
                continue
            line = current.count(b"\n", 0, start) + 1
            print(f"{path}:{line}: new or changed comment", file=sys.stderr)
            count += 1
    if count:
        print(f"Comment lint rejected {count} comment(s). Preserve design rationale in an ADR.", file=sys.stderr)
        return 1
    print("Comment lint passed.")
    return 0


def main():
    cli = argparse.ArgumentParser(description="Inventory comments or reject additions against a Git revision.")
    cli.add_argument("--base", help="Git revision to compare against (default: merge base with origin/main).")
    cli.add_argument("--inventory", action="store_true", help="List comments in tracked, in-scope files as JSON.")
    args = cli.parse_args()
    if args.inventory:
        inventory()
        return 0
    return check_comments(args.base or default_base())


if __name__ == "__main__":
    raise SystemExit(main())
