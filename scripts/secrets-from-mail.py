#!/usr/bin/env -S uv run --script
# /// script
# dependencies = ["pyyaml"]
# ///
"""Fill the EMPTY values of secrets/secrets.yaml from the user's sent mail, on this Mac only.

    haste-gmail-sent --count 150 | uv run scripts/secrets-from-mail.py [secrets-folder]

Reads JSON lines ({"from": ..., "text": ...}) on stdin, looks at what the user wrote themselves
(quoted replies are cut off) and finds phone numbers, IBANs and bank account numbers, tax, TAJ,
ID card and passport numbers, birth data, the mother's name and the home address. Only empty
values are filled, nothing is overwritten, and NO value is ever printed: the output is which ids
were filled and how many mails showed them. Review the file afterwards: a number that someone
else's mail repeated may have been picked.
"""

import json
import os
import re
import sys
from collections import Counter
from dataclasses import dataclass
from pathlib import Path

import yaml

DEFAULT_HOME = Path.home() / "haste-home"
SECRETS = Path("secrets.yaml")
SIGNATURE_LINES = 8
QUOTE_START = re.compile(
    r"^\s*(>|On .+wrote:|.+ írta:|-{2,}\s*(Original|Eredeti|Forwarded|Továbbított)|"
    r"(From|Feladó|Küldve|Sent):)",
    re.IGNORECASE,
)
PHONE = re.compile(r"(?<!\d)(?:\+36|0036|06)[ \-./]?(?:20|30|31|50|70)[ \-./]?\d{3}[ \-./]?\d{4}(?!\d)")
IBAN = re.compile(r"\bHU\d{2}(?:[ ]?\d{4}){6}\b")
ACCOUNT = re.compile(r"(?<!\d)(\d{8}-\d{8}(?:-\d{8})?)(?!\d)")
TAX = re.compile(r"(?i)ad[óo]azonos[ií]t[óo]\s*(?:jel)?\W{0,15}(8\d{9})")
TAJ = re.compile(r"(?i)\bTAJ\b\W{0,15}(\d{3}[ -]?\d{3}[ -]?\d{3})")
ID_CARD = re.compile(r"(?i)szem[eé]lyi\W{0,40}(\d{6}\s?[A-Z]{2})")
PASSPORT = re.compile(r"(?i)[uú]tlev[eé]l\W{0,40}([A-Z]{2}\s?\d{7})")
BIRTH_DATE = re.compile(
    r"(?i)sz[üu]let[ée]si\s+(?:id[őo]|d[aá]tum)\W{0,15}(\d{4})[.\-/ ]+(\d{1,2})[.\-/ ]+(\d{1,2})"
)
BIRTH_PLACE = re.compile(r"(?i)sz[üu]let[ée]si\s+hely\W{0,15}([^\n,;]{2,40})")
MOTHER = re.compile(r"(?i)anyja\s+(?:sz[üu]let[ée]si\s+)?neve\W{0,15}([^\n,;]{4,60})")
ADDRESS = re.compile(
    r"(?i)(?:lakc[ií]m|lakhely|c[ií]m)\w{0,3}\W{0,15}(\d{4})\s+([^,\n]+?),?\s+"
    r"([^,\d\n]+?)\s+(utca|út|tér|körút|krt\.?|sétány|köz|sor|fasor|park|rakpart)\s+"
    r"(\d+[A-Za-z]?)"
)


@dataclass(frozen=True)
class Found:
    value: str
    mails: int


def own_part(text: str) -> str:
    lines: list[str] = []
    for line in text.splitlines():
        if QUOTE_START.match(line):
            break
        lines.append(line)
    return "\n".join(lines)


def domestic_phone(raw: str) -> str:
    digits = re.sub(r"\D", "", raw)
    digits = "0" + digits[3:] if digits.startswith("0036") else digits
    digits = "06" + digits[2:] if digits.startswith("36") else digits
    return f"{digits[:2]} {digits[2:4]} {digits[4:7]} {digits[7:]}"


def international_phone(domestic: str) -> str:
    return "+36 " + domestic[3:]


def grouped_iban(raw: str) -> str:
    compact = re.sub(r"\s", "", raw)
    return " ".join(compact[i : i + 4] for i in range(0, len(compact), 4))


def domestic_from_iban(iban: str) -> str:
    digits = re.sub(r"\s", "", iban)[4:]
    return f"{digits[:8]}-{digits[8:16]}-{digits[16:24]}"


def most_common(counter: Counter[str], rank: int = 0) -> Found | None:
    ranked = counter.most_common()
    return Found(*ranked[rank]) if len(ranked) > rank else None


def scan(mails: list[str]) -> dict[str, Found]:
    """The values found, by secrets id. Each is counted once per mail."""
    phones: Counter[str] = Counter()
    ibans: Counter[str] = Counter()
    accounts: Counter[str] = Counter()
    single: dict[str, Counter[str]] = {}

    def note(key: str, value: str) -> None:
        single.setdefault(key, Counter())[value.strip()] += 1

    for mail in mails:
        text = own_part(mail)
        tail = "\n".join(text.strip().splitlines()[-SIGNATURE_LINES:])
        phones.update({domestic_phone(m) for m in PHONE.findall(tail)} or {domestic_phone(m) for m in PHONE.findall(text)})
        ibans.update({grouped_iban(m) for m in IBAN.findall(text)})
        accounts.update(set(ACCOUNT.findall(text)))
        for key, pattern in (
            ("tax_id", TAX),
            ("taj_number", TAJ),
            ("id_card_number", ID_CARD),
            ("passport_number", PASSPORT),
            ("birth.place", BIRTH_PLACE),
            ("mother.birth_name_full", MOTHER),
        ):
            for m in set(pattern.findall(text)):
                note(key, re.sub(r"\s+", " ", m))
        for y, mo, d in set(BIRTH_DATE.findall(text)):
            note("birth.date_iso", f"{int(y):04d}-{int(mo):02d}-{int(d):02d}")
            note("birth.date_hu", f"{int(y):04d}. {int(mo):02d}. {int(d):02d}.")
        for postal, city, street, kind, number in set(ADDRESS.findall(text)):
            note("address.postal_code", postal)
            note("address.city", city.strip())
            note("address.street_name", street.strip())
            note("address.street_type", kind.strip())
            note("address.house_number", number)
            note("address.full_hu", f"{postal} {city.strip()}, {street.strip()} {kind} {number}.")

    found: dict[str, Found] = {}
    if (p := most_common(phones)) is not None:
        found["phone.domestic"] = p
        found["phone.international"] = Found(international_phone(p.value), p.mails)
    for rank, prefix in enumerate(("bank.main", "bank.other")):
        if (i := most_common(ibans, rank)) is not None:
            found[f"{prefix}.iban"] = i
            found[f"{prefix}.account_domestic"] = Found(domestic_from_iban(i.value), i.mails)
    for rank, prefix in enumerate(("bank.main", "bank.other")):
        key = f"{prefix}.account_domestic"
        if key not in found and (a := most_common(accounts, rank)) is not None:
            found[key] = a
    for key, counter in single.items():
        if (v := most_common(counter)) is not None:
            found[key] = v
    if "mother.birth_name_full" in found:
        family, _, given = found["mother.birth_name_full"].value.partition(" ")
        if given:
            found["mother.birth_family"] = Found(family, found["mother.birth_name_full"].mails)
            found["mother.birth_given"] = Found(given, found["mother.birth_name_full"].mails)
    return found


def fill_file(path: Path, found: dict[str, Found]) -> list[str]:
    """Put each found value on the empty `value` line of its item; returns the ids filled."""
    raw = yaml.safe_load(path.read_text("utf-8")) or []
    empty = {str(e["id"]) for e in raw if not str(e.get("value") or "").strip()}
    lines = path.read_text("utf-8").splitlines(keepends=True)
    filled: list[str] = []
    current: str | None = None
    for n, line in enumerate(lines):
        if line.startswith("- id:"):
            current = line.split(":", 1)[1].strip()
        elif current in found and current in empty and line.strip() == 'value: ""':
            safe = found[current].value.replace("\\", "\\\\").replace('"', '\\"')
            lines[n] = f'  value: "{safe}"\n'
            filled.append(current)
    if filled:
        tmp = path.with_suffix(".tmp")
        tmp.write_text("".join(lines), "utf-8")
        tmp.chmod(0o600)
        tmp.replace(path)
    return filled


def read_mails(stream: "sys.stdin.__class__") -> list[str]:
    mails: list[str] = []
    for line in stream:
        if line.strip():
            mails.append(str(json.loads(line).get("text") or ""))
    return mails


def main() -> None:
    home = (
        Path(sys.argv[1])
        if len(sys.argv) > 1
        else Path(
            os.environ.get("HASTE_SECRETS_DIR")
            or Path(os.environ.get("HASTE_WORKDIR") or DEFAULT_HOME) / "secrets"
        )
    ).expanduser()
    mails = read_mails(sys.stdin)
    found = scan(mails)
    filled = fill_file(home / SECRETS, found)
    print(f"{len(mails)} sent mails read")
    for key in sorted(found):
        state = "filled" if key in filled else "already had a value"
        print(f"  {key}: {state} (seen in {found[key].mails} mail(s))")
    print(f"{len(filled)} values written; nothing is shown here, open the file to check them")


if __name__ == "__main__":
    main()
