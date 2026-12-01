#!/usr/bin/env -S uv run --script
# /// script
# dependencies = ["pyyaml"]
# ///
"""haste-secret: fill documents with the user's personal data without showing it to the caller.

The values live in `<secrets>/secrets.yaml` (by default the `secrets` folder of the notes vault). This tool
never prints a value. A document holds placeholders like `{{secret:name.id_card}}`; `fill` writes
a copy with the values into `<secrets>/filled/`, a folder the agent is not allowed to read, and
prints only where it went.

    haste-secret list [PREFIX]     the ids, names and descriptions (and whether a value is set)
    haste-secret check FILE        which placeholders FILE has, and which cannot be filled
    haste-secret fill FILE         write the filled copy into <home>/filled/ and say where

<home> is $HASTE_WORKDIR (the notes vault), <secrets> is $HASTE_SECRETS_DIR, or <home>/secrets.
Text files and .docx are supported.
"""

import argparse
import os
import re
import sys
import zipfile
from dataclasses import dataclass
from pathlib import Path
from typing import Any
from xml.sax.saxutils import escape

import yaml

DEFAULT_HOME = Path.home() / "haste-home"
SECRETS_FILE = "secrets.yaml"
FILLED = Path("filled")
PLACEHOLDER = re.compile(r"\{\{secret:([A-Za-z0-9_.]+)\}\}")
DOCX_PARTS = re.compile(r"^word/(document|header\d*|footer\d*)\.xml$")
PARAGRAPH = re.compile(r"<w:p[ >].*?</w:p>", re.DOTALL)
TEXT_RUN = re.compile(r"(<w:t(?: [^>]*)?>)(.*?)(</w:t>)", re.DOTALL)


@dataclass(frozen=True)
class Item:
    id: str
    name_hu: str
    name_en: str
    description: str
    value: str


@dataclass(frozen=True)
class Report:
    found: list[str]
    unknown: list[str]
    empty: list[str]

    @property
    def ok(self) -> bool:
        return not self.unknown and not self.empty


def home_dir() -> Path:
    return Path(os.environ.get("HASTE_WORKDIR") or DEFAULT_HOME).expanduser()


def secrets_dir() -> Path:
    return Path(os.environ.get("HASTE_SECRETS_DIR") or home_dir() / "secrets").expanduser()


def load_items(secrets: Path) -> dict[str, Item]:
    raw: list[dict[str, Any]] = yaml.safe_load((secrets / SECRETS_FILE).read_text("utf-8")) or []
    items = {
        str(e["id"]): Item(
            id=str(e["id"]),
            name_hu=str(e.get("name_hu", "")),
            name_en=str(e.get("name_en", "")),
            description=str(e.get("description", "")),
            value=str(e.get("value") or ""),
        )
        for e in raw
    }
    if len(items) != len(raw):
        raise SystemExit("secrets.yaml: the ids must be unique")
    return items


def placeholders(text: str) -> list[str]:
    seen: list[str] = []
    for found in PLACEHOLDER.findall(text):
        if found not in seen:
            seen.append(found)
    return seen


def report_for(text: str, items: dict[str, Item]) -> Report:
    found = placeholders(text)
    return Report(
        found=found,
        unknown=[i for i in found if i not in items],
        empty=[i for i in found if i in items and not items[i].value],
    )


def fill_text(text: str, items: dict[str, Item]) -> str:
    return PLACEHOLDER.sub(lambda m: items[m.group(1)].value, text)


def _docx_paragraph(paragraph: str, items: dict[str, Item]) -> str:
    """Word splits text into runs anywhere: join a paragraph's runs, fill, put it in the first."""
    runs = TEXT_RUN.findall(paragraph)
    joined = "".join(r[1] for r in runs)
    if "{{secret:" not in joined:
        return paragraph
    filled = PLACEHOLDER.sub(lambda m: escape(items[m.group(1)].value), joined)
    done = False

    def one(match: re.Match[str]) -> str:
        nonlocal done
        if done:
            return f"{match.group(1)}{match.group(3)}"
        done = True
        return f'{match.group(1).replace("<w:t>", "<w:t xml:space=\"preserve\">")}{filled}{match.group(3)}'

    return TEXT_RUN.sub(one, paragraph)


def docx_texts(path: Path) -> list[str]:
    with zipfile.ZipFile(path) as z:
        parts = [n for n in z.namelist() if DOCX_PARTS.match(n)]
        return [
            "".join(r[1] for r in TEXT_RUN.findall(p))
            for n in parts
            for p in PARAGRAPH.findall(z.read(n).decode("utf-8"))
        ]


def fill_docx(source: Path, target: Path, items: dict[str, Item]) -> None:
    with zipfile.ZipFile(source) as src, zipfile.ZipFile(target, "w", zipfile.ZIP_DEFLATED) as out:
        for info in src.infolist():
            data = src.read(info.filename)
            if DOCX_PARTS.match(info.filename):
                xml = data.decode("utf-8")
                xml = PARAGRAPH.sub(lambda m: _docx_paragraph(m.group(0), items), xml)
                data = xml.encode("utf-8")
            out.writestr(info, data)


def read_document(path: Path) -> str:
    if path.suffix.lower() == ".docx":
        return "\n".join(docx_texts(path))
    try:
        return path.read_text("utf-8")
    except UnicodeDecodeError:
        raise SystemExit(f"{path}: not a text file or .docx (PDF forms are not supported)")


def target_for(source: Path, home: Path, secrets: Path) -> Path:
    resolved = source.resolve()
    if resolved.is_relative_to((secrets / FILLED).resolve()):
        raise SystemExit("that file is already a filled copy")
    try:
        relative = resolved.relative_to(home.resolve())
    except ValueError:
        relative = Path(resolved.name)
    return secrets / FILLED / relative


def cmd_list(secrets: Path, prefix: str) -> int:
    for item in load_items(secrets).values():
        if item.id.startswith(prefix):
            state = "set" if item.value else "EMPTY"
            print(f"{item.id}\t{item.name_hu} / {item.name_en}\t[{state}]\t{item.description}")
    return 0


def cmd_check(secrets: Path, file: Path) -> int:
    report = report_for(read_document(file), load_items(secrets))
    print(f"placeholders: {', '.join(report.found) or 'none'}")
    if report.unknown:
        print(f"unknown ids: {', '.join(report.unknown)}")
    if report.empty:
        print(f"no value yet (the user must fill these in): {', '.join(report.empty)}")
    if report.ok and report.found:
        print("everything can be filled")
    return 0 if report.ok else 1


def cmd_fill(home: Path, secrets: Path, file: Path) -> int:
    items = load_items(secrets)
    report = report_for(read_document(file), items)
    if not report.ok:
        print("not filled:", file=sys.stderr)
        if report.unknown:
            print(f"  unknown ids: {', '.join(report.unknown)}", file=sys.stderr)
        if report.empty:
            print(f"  no value yet: {', '.join(report.empty)}", file=sys.stderr)
        return 1
    target = target_for(file, home, secrets)
    target.parent.mkdir(parents=True, exist_ok=True)
    if file.suffix.lower() == ".docx":
        fill_docx(file, target, items)
    else:
        target.write_text(fill_text(file.read_text("utf-8"), items), encoding="utf-8")
    target.chmod(0o600)
    print(f"filled copy: {target}")
    print(f"used: {', '.join(report.found) or 'nothing'}")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="haste-secret", description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="cmd", required=True)
    sub.add_parser("list").add_argument("prefix", nargs="?", default="")
    sub.add_parser("check").add_argument("file", type=Path)
    sub.add_parser("fill").add_argument("file", type=Path)
    args = parser.parse_args(argv)
    home, secrets = home_dir(), secrets_dir()
    if args.cmd == "list":
        return cmd_list(secrets, args.prefix)
    if args.cmd == "check":
        return cmd_check(secrets, args.file)
    return cmd_fill(home, secrets, args.file)


if __name__ == "__main__":
    raise SystemExit(main())
