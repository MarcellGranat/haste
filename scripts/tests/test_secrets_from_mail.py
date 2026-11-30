import importlib.util
import io
import json
from pathlib import Path

SPEC = importlib.util.spec_from_file_location(
    "from_mail", Path(__file__).parent.parent / "secrets-from-mail.py"
)
assert SPEC and SPEC.loader
mod = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(mod)

MAIL_1 = """Szia!
A számlaszámom HU42 1177 3016 1111 1018 0000 0000, kérlek utalj.
Lakcímem: 1111 Budapest, Példa utca 12
Üdv,
Teszt Elek
06 30 123 4567

On Mon, 1 Jan 2026 Valaki <v@x.hu> wrote:
> hívj a 06 20 999 8888 számon, számlaszám: 11111111-22222222-33333333
"""
MAIL_2 = "Tel: +36 30 123 4567\nAdóazonosító jel: 8123456789\nSzületési idő: 1990. 2. 3.\n"

YAML = """\
- id: phone.domestic
  name_hu: "T"
  name_en: "P"
  description: "d"
  value: ""
- id: phone.international
  name_hu: "T"
  name_en: "P"
  description: "d"
  value: ""
- id: bank.main.iban
  name_hu: "I"
  name_en: "I"
  description: "d"
  value: ""
- id: bank.main.account_domestic
  name_hu: "A"
  name_en: "A"
  description: "d"
  value: ""
- id: tax_id
  name_hu: "A"
  name_en: "T"
  description: "d"
  value: "already here"
- id: birth.date_iso
  name_hu: "S"
  name_en: "B"
  description: "d"
  value: ""
- id: address.postal_code
  name_hu: "S"
  name_en: "B"
  description: "d"
  value: ""
"""


def test_quoted_replies_are_cut_and_the_signature_phone_wins() -> None:
    found = mod.scan([MAIL_1, MAIL_2])
    assert found["phone.domestic"].value == "06 30 123 4567"
    assert found["phone.international"].value == "+36 30 123 4567"
    assert found["phone.domestic"].mails == 2
    assert found["bank.main.iban"].value == "HU42 1177 3016 1111 1018 0000 0000"
    # the domestic number is the 24 digits behind the IBAN check digits
    assert found["bank.main.account_domestic"].value == "11773016-11111018-00000000"
    assert "11111111-22222222-33333333" not in str(found), "the quoted number is not taken"
    assert found["birth.date_iso"].value == "1990-02-03"
    assert found["address.postal_code"].value == "1111"


def test_only_empty_values_are_filled_and_nothing_is_printed(
    tmp_path: Path, monkeypatch, capsys
) -> None:
    (tmp_path / "secrets").mkdir()
    secrets = tmp_path / "secrets" / "secrets.yaml"
    secrets.write_text(YAML, "utf-8")
    mails = "\n".join(json.dumps({"from": "x", "text": t}) for t in (MAIL_1, MAIL_2))
    monkeypatch.setattr("sys.stdin", io.StringIO(mails))
    monkeypatch.setattr("sys.argv", ["x", str(tmp_path)])
    mod.main()
    out = capsys.readouterr().out
    assert "06 30" not in out and "HU42" not in out and "8123456789" not in out
    assert "phone.domestic: filled" in out and "tax_id: already had a value" in out
    text = secrets.read_text("utf-8")
    assert 'value: "06 30 123 4567"' in text and 'value: "already here"' in text
    assert oct(secrets.stat().st_mode & 0o777) == "0o600"
