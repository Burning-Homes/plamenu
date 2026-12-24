#!/usr/bin/env python3
"""Check embedded catalogs and literal lookups. No build or third-party modules."""
from __future__ import annotations

import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SRC = ROOT / "crates/server/src"
WEB = SRC / "web"
LANGUAGES = ("en-US", "ru")
MESSAGE = re.compile(r"^([a-zA-Z][\w-]*)\s*=\s?(.*)$")
VARIABLE = re.compile(r"\$([a-zA-Z][\w-]*)")
RUST_LOOKUP = re.compile(r'\.(?:text|plain|markup)(?:_with)?\(\s*"([\w-]+)"')
JS_LOOKUP = re.compile(r'\bplamenuText\(\s*["\']([\w-]+)["\']')


def inventory(path: Path) -> dict[str, set[str]]:
    """Record each message and its variables, including multiline select variants."""
    entries: dict[str, set[str]] = {}
    key = None
    for number, line in enumerate(path.read_text().splitlines(), 1):
        if match := MESSAGE.match(line):
            key = match[1]
            if key in entries:
                raise ValueError(f"{path}:{number}: duplicate {key}")
            entries[key] = set(VARIABLE.findall(match[2]))
        elif not line or line.startswith("#"):
            key = None
        elif key and (line[0].isspace() or line.startswith("}")):
            entries[key].update(VARIABLE.findall(line))
    return entries

# High-signal presentation sinks. This catches direct copy bypasses without
# mistaking HTTP headers, CSS selectors, sample URLs or key names for UI text.
VISIBLE_JS = re.compile(
    r"""(?:\b(?:textContent|ariaLabel|placeholder|title)\s*[:=]\s*|"""
    r"""\.setAttribute\(\s*['"](?:aria-label|title|placeholder)['"]\s*,\s*)"""
    r"""(['"])([A-Za-z][A-Za-z ,?!…’'-]+)\1"""
)
MAUD_SENTENCE = re.compile(
    r'\b(?:h[1-6]|p|button|summary|legend|th|label|option)\s*\{\s*"([A-Z][^"\n]* [a-z][^"\n]*)"\s*}'
)


def presentation_bypasses() -> list[str]:
    problems = []
    for script in ("app.js", "search.js", "live-broadcast.js", "chat/client.js", "chat/standalone.js",
                   "webxdc-host.js", "music-embed.js", "music-embed-frame.js"):
        path = WEB / "assets" / script
        source = path.read_text()
        for match in VISIBLE_JS.finditer(source):
            if match[2] == "ALT":  # Standard alt-text badge.
                continue
            line = source.count("\n", 0, match.start()) + 1
            problems.append(f"{path.relative_to(ROOT)}:{line}: localize {match[2]!r}")
    for path in WEB.rglob("*.rs"):
        source = path.read_text().split("#[cfg(test)]", 1)[0]
        for match in MAUD_SENTENCE.finditer(source):
            line = source.count("\n", 0, match.start()) + 1
            problems.append(f"{path.relative_to(ROOT)}:{line}: localize {match[1]!r}")
    return problems


def main() -> None:
    problems = presentation_bypasses()
    for resource, pattern, files in [
        ("main", RUST_LOOKUP, SRC.rglob("*.rs")),
        ("browser", JS_LOOKUP, WEB.joinpath("assets").rglob("*.js")),
    ]:
        en, ru = (inventory(WEB / "locales" / tag / f"{resource}.ftl") for tag in LANGUAGES)
        for key in sorted(en.keys() | ru.keys()):
            if key not in en or key not in ru or en[key] != ru[key]:
                problems.append(f"{resource}:{key}: en-US={en.get(key)} ru={ru.get(key)}")
        for path in files:
            if path.name.endswith(".min.js"):
                continue
            source = path.read_text()
            for match in pattern.finditer(source):
                if match[1] not in en:
                    line = source.count("\n", 0, match.start()) + 1
                    problems.append(f"{path.relative_to(ROOT)}:{line}: missing {match[1]}")
        print(f"{resource}: {len(en)} English and {len(ru)} Russian messages")
    if problems:
        raise SystemExit("\n".join(problems))


if __name__ == "__main__":
    main()
