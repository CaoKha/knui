"""Part of adblock.sh: makes the filter lists that it downloaded into the rules that the web engine reads."""

import pathlib
import re
import sys

# What the lists can ask about the browser that reads them.
HAS = {"env_chromium", "ext_ublock"}


def holds(condition, name):
    """Whether this engine is one that an !#if is for."""
    asked = [part.strip() for part in re.sub(r"[()]", "", condition).split("||")]
    if not all(re.fullmatch(r"!?\w+", part) for part in asked):
        raise SystemExit(f"{name}: can't read the condition {condition!r}")
    return any((part.lstrip("!") in HAS) != part.startswith("!") for part in asked)


def rules(text, name):
    """The rules of a list that are for this engine: without the parts for other browsers."""
    inside = []
    for line in text.split("\n"):
        if found := re.match(r"!#(if|else|endif)\b\s*(.*)", line):
            word, condition = found.groups()
            if word == "if":
                inside.append(holds(condition, name))
            elif not inside:
                raise SystemExit(f"{name}: an !#{word} has no !#if")
            elif word == "else":
                inside.append(not inside.pop())
            else:
                inside.pop()
        elif all(inside) and line and not line.startswith("!"):
            yield line
    if inside:
        raise SystemExit(f"{name}: an !#if has no end")


folder = pathlib.Path(sys.argv[1])
for lists, to in [("filters", "ublock.txt"), ("thirdparties", "easylist.txt")]:
    files = sorted((folder / lists).iterdir())
    found = [rule for file in files for rule in rules(file.read_text("utf-8", "replace"), file.name)]
    (folder / to).write_text("\n".join(found) + "\n", "utf-8")
