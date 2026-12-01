import importlib.util
import os
import zipfile
from pathlib import Path

import pytest

SPEC = importlib.util.spec_from_file_location(
    "haste_secret", Path(__file__).parent.parent / "haste-secret.py"
)
assert SPEC and SPEC.loader
haste_secret = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(haste_secret)

SECRETS = """\
- id: name.id_card
  name_hu: "Teljes név a személyi igazolványban"
  name_en: "Full name as on the ID card"
  description: "As printed."
  value: "Granát Marcell Péter"
- id: phone.domestic
  name_hu: "Telefonszám"
  name_en: "Phone"
  description: "Domestic."
  value: "06 30 123 4567"
- id: tax_id
  name_hu: "Adóazonosító jel"
  name_en: "Tax id"
  description: "Tax."
  value: ""
"""


@pytest.fixture
def home(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    vault = tmp_path / "vault"
    vault.mkdir()
    (tmp_path / "secrets").mkdir()
    (tmp_path / "secrets" / "secrets.yaml").write_text(SECRETS, encoding="utf-8")
    monkeypatch.setenv("HASTE_WORKDIR", str(vault))
    monkeypatch.setenv("HASTE_SECRETS_DIR", str(tmp_path / "secrets"))
    return vault


def test_fill_writes_the_copy_into_filled_and_prints_no_value(
    home: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    doc = home / "cases" / "form" / "form.md"
    doc.parent.mkdir(parents=True)
    doc.write_text("Név: {{secret:name.id_card}}\nTel: {{secret:phone.domestic}}\n", "utf-8")
    assert haste_secret.main(["fill", str(doc)]) == 0
    out = home.parent / "secrets" / "filled" / "cases" / "form" / "form.md"
    assert out.read_text("utf-8") == "Név: Granát Marcell Péter\nTel: 06 30 123 4567\n"
    printed = capsys.readouterr().out
    assert "Granát" not in printed and "06 30" not in printed
    assert "name.id_card" in printed
    assert doc.read_text("utf-8").count("{{secret:") == 2, "the original keeps its placeholders"


def test_nothing_is_filled_when_an_id_is_unknown_or_has_no_value(home: Path) -> None:
    doc = home / "a.md"
    doc.write_text("{{secret:tax_id}} {{secret:nope}} {{secret:name.id_card}}", "utf-8")
    assert haste_secret.main(["check", str(doc)]) == 1
    assert haste_secret.main(["fill", str(doc)]) == 1
    assert not (home.parent / "secrets" / "filled").exists()


def test_list_shows_state_but_never_values(
    home: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    assert haste_secret.main(["list", "phone"]) == 0
    text = capsys.readouterr().out
    assert "phone.domestic" in text and "[set]" in text and "06 30" not in text


def test_a_docx_with_a_placeholder_split_over_runs_is_filled(home: Path) -> None:
    xml = (
        '<w:document><w:body><w:p><w:r><w:t>Név: {{sec</w:t></w:r>'
        '<w:r><w:t>ret:name.id_card}}</w:t></w:r></w:p></w:body></w:document>'
    )
    source = home / "form.docx"
    with zipfile.ZipFile(source, "w") as z:
        z.writestr("word/document.xml", xml)
    assert haste_secret.main(["check", str(source)]) == 0
    assert haste_secret.main(["fill", str(source)]) == 0
    with zipfile.ZipFile(home.parent / "secrets" / "filled" / "form.docx") as z:
        assert "Név: Granát Marcell Péter" in z.read("word/document.xml").decode("utf-8")
    assert oct(os.stat(home.parent / "secrets" / "filled" / "form.docx").st_mode & 0o777) == "0o600"


def test_a_filled_copy_cannot_be_filled_again(home: Path) -> None:
    filled = home.parent / "secrets" / "filled"
    filled.mkdir()
    copy = filled / "x.md"
    copy.write_text("{{secret:name.id_card}}", "utf-8")
    with pytest.raises(SystemExit):
        haste_secret.main(["fill", str(copy)])
