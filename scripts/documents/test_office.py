"""Autonomous operator-CLI tests. Run with python3 -B -m unittest discover."""
import hashlib
import io
import json
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
import zipfile

from office import publish
from office_package import CT, PR, R, S, W

CLI = Path(__file__).with_name("office.py")
SHEET = "xl/worksheets/ledger.xml"
STYLE = "xl/styles.xml"
SHARED = "xl/strings.xml"
DOC = "word/document.xml"


def tag(ns, name, content, attr=""):
    return f'<{name} xmlns="{ns[1:-1]}" {attr}>{content}</{name}>'


def rels(pairs):
    return tag(PR, "Relationships", "".join(
        f'<Relationship Id="rel{i}" Type="{R}/{kind}" Target="{path}"/>' for i,(kind,path) in enumerate(pairs)))


def parts(main, parts_with_types):
    prefix = "application/vnd.openxmlformats-officedocument."
    types = '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
    for name,(kind,_) in parts_with_types.items():
        types += f'<Override PartName="/{name}" ContentType="{prefix}{kind}"/>'
    return {"[Content_Types].xml": tag(CT, "Types", types),
            "_rels/.rels": rels([("officeDocument", main)]),
            **{name: data for name,(_,data) in parts_with_types.items()}}


def workbook(cells=None, epoch="0"):
    cells = cells if cells is not None else '<c r="B2" t="s"><v>0</v></c><c r="XFD2" s="1"><v>61</v></c>'
    wb = "xl/workbook.xml"
    data = parts(wb, {
        wb: ("spreadsheetml.sheet.main+xml", tag(S, "workbook",
             f'<workbookPr date1904="{epoch}"/><sheets><sheet name="Ledger" sheetId="2" r:id="rel0"/></sheets>',
             f'xmlns:r="{R}"')),
        SHEET: ("spreadsheetml.worksheet+xml", tag(S, "worksheet", f'<sheetData><row r="2">{cells}</row></sheetData>')),
        STYLE: ("spreadsheetml.styles+xml", tag(S, "styleSheet", '<cellXfs><xf numFmtId="0"/><xf numFmtId="14"/></cellXfs>')),
        SHARED: ("spreadsheetml.sharedStrings+xml", tag(S, "sst", '<si><r><t>На</t></r><r><t>чало</t></r></si>'))})
    data["xl/_rels/workbook.xml.rels"] = rels([("worksheet","/"+SHEET),("styles","styles.xml"),("sharedStrings","strings.xml")])
    return data


def word(body):
    return parts(DOC, {DOC: ("wordprocessingml.document.main+xml", tag(W, "document", "<body>"+body+"</body>"))})


def zipper(entries):
    data = io.BytesIO()
    with zipfile.ZipFile(data, "w", zipfile.ZIP_DEFLATED) as z:
        for path, content in entries.items():
            z.writestr(path, content)
    return data.getvalue()


class OfficeTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.source = self.root / "ledger.xlsx"
        self.bundle = self.root / "bundle.json"
        self.out = self.root / "extract.json"

    def cli(self, action, *more, ok):
        result = subprocess.run([sys.executable, "-B", str(CLI), action, self.source, self.bundle, *more],
                                capture_output=True, text=True)
        self.assertEqual(result.returncode == 0, ok, result.stderr)
        self.assertNotIn("Traceback", result.stderr)
        return result

    def reject(self, data, message=""):
        self.source.write_bytes(data if isinstance(data, bytes) else zipper(data))
        self.assertIn(message, self.cli("import", ok=False).stderr)
        self.assertFalse(self.bundle.exists())

    def test_sparse_rich_strings_dates_and_provenance(self):
        self.source.write_bytes(zipper(workbook()))
        self.cli("import", ok=True)
        self.cli("verify", "--emit", self.out, ok=True)
        packet = json.loads(self.bundle.read_bytes())
        payload = json.loads(self.out.read_bytes())
        self.assertEqual(payload, packet["extract"])
        digest = lambda b: hashlib.sha256(b).hexdigest()
        self.assertEqual(packet["manifest"]["source_sha256"], digest(self.source.read_bytes()))
        self.assertEqual(packet["manifest"]["extract_sha256"], digest(self.out.read_bytes()))
        manifest = (json.dumps(packet["manifest"], sort_keys=True, indent=2, ensure_ascii=False)+"\n").encode()
        self.assertEqual(packet["manifest_sha256"], digest(manifest))
        self.assertEqual(payload["sheets"], [{"sheet": "Ledger", "cells": [
            {"at":"B2","kind":"text","value":"Начало"}, {"at":"XFD2","kind":"date","value":"1900-03-01"}]}])

    def test_word_block_order_multiple_paragraphs_tabs(self):
        self.source = self.root / "brief.docx"
        a = "<p><r><t>one</t><tab/><t>two</t><br/><t>three</t></r></p>"
        b = "<p><r><t>next</t></r></p>"
        self.source.write_bytes(zipper(word(a+"<tbl><tr><tc>"+a+b+"</tc></tr></tbl>"+b)))
        self.cli("import", ok=True)
        blocks = json.loads(self.bundle.read_bytes())["extract"]["body"]
        self.assertEqual([b["at"] for b in blocks], ["P1","T1","P2"])
        self.assertEqual(blocks[1]["rows"], [{"at":"T1:R1","cells":[["one\ttwo\nthree","next"]]}])

    def test_no_hidden_or_merged_word_cells(self):
        self.source = self.root / "brief.docx"
        self.reject(word("<tbl><tr><tc><tcPr><gridSpan/></tcPr><p/></tc></tr></tbl>"), "gridSpan")
        self.reject(word("<p><del><r><t>old</t></r></del></p>"), "del")

    def test_1904_and_custom_iso_date(self):
        data = workbook('<c r="C2" s="1"><v>0</v></c>', epoch="1")
        data[STYLE] = data[STYLE].replace("<cellXfs>", '<numFmts><numFmt numFmtId="164" formatCode="yyyy-mm-dd"/></numFmts><cellXfs>').replace('"14"', '"164"')
        self.source.write_bytes(zipper(data))
        self.cli("import", ok=True)
        self.assertEqual(json.loads(self.bundle.read_bytes())["extract"]["sheets"][0]["cells"][0]["value"], "1904-01-01")

    def test_unsupported_value_styles_and_coordinates(self):
        for cells,reason in [
            ('<c r="B2"><f>1+1</f><v>99</v></c>', "formula"),
            ('<c r="B2" s="1"><v>60</v></c>', "serial date"),
            ('<c r="B2" s="1"><v>8.5</v></c>', "fractional"),
            ('<c r="B2" s="2"><v>12</v></c>', "style"),
            ('<c r="B2" t="e"><v>#N/A</v></c>', "cell type"),
            ('<c r="A3"><v>12</v></c>', "address"),
            ('<c r="B2"/><c r="B2"/>', "column"),
            ('<c r="XFE2"/>', "column")]:
            with self.subTest(cells=cells):
                self.reject(workbook(cells), reason)
        data = workbook()
        data[STYLE] = data[STYLE].replace('numFmtId="14"', 'numFmtId="46"')
        self.reject(data, "style")

    def test_external_relationship_and_wrong_type(self):
        data = workbook()
        data["_rels/.rels"] = data["_rels/.rels"].replace("Target=", 'TargetMode="External" Target=')
        self.reject(data, "relationship")
        data = workbook()
        data["[Content_Types].xml"] = data["[Content_Types].xml"].replace("spreadsheetml.sheet.main+xml","spreadsheetml.template.main+xml")
        self.reject(data, "content type")
        data = workbook()
        del data[SHEET]
        self.reject(data, "invalid content type override")

    def test_duplicate_traversal_and_bounded_zip_xml(self):
        data = workbook()
        for key in ("../stray", "XL/STYLES.XML", "/out.xml"):
            self.reject({**data, key: "x"})
        self.reject({**data, "big": b"0"*(2*1024*1024+1)}, "size")
        self.reject({**data, **{f"part-{i}":"x" for i in range(256)}}, "directory")
        modified = bytearray(zipper(data))
        struct.pack_into("<HH", modified, len(modified)-14, 1, 1)
        self.reject(bytes(modified), "directory")
        dtd = '<!DOCTYPE worksheet [<!ENTITY key "secret">]>'
        self.reject({**data, SHEET: (dtd + data[SHEET]).encode("utf-16")}, "DTD")
        self.reject({**data, SHEET: "<a>"*65+"</a>"*65}, "complexity")

    def test_missing_changed_original_and_tampered_bundle(self):
        data = zipper(workbook())
        self.source.write_bytes(data)
        self.cli("import", ok=True)
        self.source.unlink()
        self.cli("verify", "--emit", self.out, ok=False)
        self.source.write_bytes(zipper(workbook(epoch="1")))
        self.cli("verify", "--emit", self.out, ok=False)
        self.source.write_bytes(data)
        self.bundle.write_bytes(self.bundle.read_bytes().replace(b"1900-03-01", b"2020-03-01"))
        self.cli("verify", "--emit", self.out, ok=False)
        self.assertFalse(self.out.exists())

    def test_literal_boolean_blank_iso_and_decimal_spelling(self):
        cells = ('<c r="A2" t="b"><v>0</v></c><c r="B2"/><c r="C2" t="d"><v>2024-02-29</v></c>'
                 '<c r="D2"><v>1.200E-09</v></c>')
        self.source.write_bytes(zipper(workbook(cells)))
        self.cli("import", ok=True)
        values = json.loads(self.bundle.read_bytes())["extract"]["sheets"][0]["cells"]
        self.assertEqual([(c["kind"], c["value"]) for c in values],
                         [("boolean",False), ("blank",None), ("date","2024-02-29"), ("number","1.200E-09")])

    def test_reject_ambiguous_relationships_and_hidden_default_rows(self):
        data = workbook()
        rel = "xl/_rels/workbook.xml.rels"
        self.reject({**data, rel:data[rel].replace("rel1", "rel0")}, "relationship")
        self.reject({**data, rel:data[rel].replace("/styles\"", "/other\"")}, "styles")
        hidden = data[SHEET].replace("<sheetData>", '<sheetFormatPr zeroHeight="1"/><sheetData>')
        self.reject({**data, SHEET:hidden}, "hidden")

    def test_no_overwrites_or_partial_publishes(self):
        self.source.write_bytes(zipper(workbook()))
        self.bundle.write_bytes(b"existing")
        self.cli("import", ok=False)
        self.assertEqual(self.bundle.read_bytes(), b"existing")
        self.bundle.unlink()
        self.cli("import", ok=True)
        self.out.symlink_to(self.root / "missing")
        self.cli("verify", "--emit", self.out, ok=False)
        self.assertTrue(self.out.is_symlink())
        self.out.unlink()
        with patch("os.link", side_effect=KeyboardInterrupt), self.assertRaises(KeyboardInterrupt):
            publish(self.out, b"incomplete")
        self.assertFalse(self.out.exists())
        self.assertFalse(list(self.root.glob(".office-*")))


if __name__ == "__main__":
    unittest.main()

