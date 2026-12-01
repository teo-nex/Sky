"""Literal document content with original paragraph, table and cell addresses."""
import datetime
import posixpath
import re

from office_package import CONTENT, R, S, W, children, one, require


def paragraph(p):
    chunks = []
    for run in children(p, W, "pPr r"):
        if run.tag == W+"pPr":
            children(run, W, "pStyle keepNext keepLines spacing ind jc tabs contextualSpacing widowControl")
            continue
        for item in children(run, W, "rPr t tab br cr"):
            if item.tag == W+"rPr":
                children(item, W, "rStyle rFonts b bCs i iCs color sz szCs u lang highlight")
            elif item.tag == W+"t":
                require(not len(item), "invalid Word text")
                chunks.append(item.text or "")
            else:
                chunks.append("\t" if item.tag == W+"tab" else "\n")
    return "".join(chunks)


def word(pkg):
    doc = pkg.xml(pkg.main, W+"document")
    children(doc, W, "body background")
    blocks = []
    pars = tables = 0
    for elem in children(one(doc, W+"body"), W, "p tbl sectPr"):
        if elem.tag == W+"p":
            pars += 1
            blocks.append({"at": f"P{pars}", "text": paragraph(elem)})
        elif elem.tag == W+"tbl":
            tables += 1
            rows = []
            children(elem, W, "tblPr tblGrid tr")
            for n,row in enumerate(elem.findall(W+"tr"), 1):
                cells = []
                for cell in children(row, W, "tc"):
                    children(cell, W, "p tcPr")
                    for props in cell.findall(W+"tcPr"):
                        children(props, W, "tcW tcMar tcBorders shd vAlign")
                    parts = [paragraph(p) for p in cell.findall(W+"p")]
                    require(parts, "empty Word table cell")
                    cells.append(parts)
                require(cells and (not rows or len(cells) == len(rows[0]["cells"])), "irregular Word table")
                rows.append({"at": f"T{tables}:R{n}", "cells": cells})
            require(rows, "empty Word table")
            blocks.append({"at": f"T{tables}", "rows": rows})
        else:
            children(elem, W, "pgSz pgMar cols docGrid type titlePg")
    return {"body": blocks}


def natural(s, maximum=1048576):
    require(s is not None and re.fullmatch(r"[0-9]{1,9}", s) and int(s) <= maximum, "invalid integer index")
    return int(s)


def string_value(item):
    parts = children(item, S, "t r")
    require(parts and (len(parts) == 1 or all(p.tag == S+"r" for p in parts)), "ambiguous string")
    buf = []
    for part in parts:
        if part.tag == S+"r":
            children(part, S, "rPr t")
            part = one(part, S+"t")
        require(not len(part), "invalid spreadsheet text")
        buf.append(part.text or "")
    text = "".join(buf)
    require(len(text) <= 32767 and not re.search(r"_x[0-9a-fA-F]{4}_", text), "unsupported spreadsheet string")
    return text


def number_formats(root):
    formats = {}
    groups = root.findall(S+"numFmts")
    require(len(groups) <= 1, "duplicate numFmts")
    for group in groups:
        for nf in children(group, S, "numFmt"):
            i = natural(nf.get("numFmtId"), 65535)
            require(i >= 164 and i not in formats, "ambiguous number format")
            formats[i] = nf.get("formatCode", "")
    bases = root.findall(S+"cellStyleXfs")
    require(len(bases) <= 1, "duplicate base style table")
    base_formats = [natural(x.get("numFmtId", "0")) for x in children(bases[0], S, "xf")] if bases else []
    result = []
    for xf in children(one(root, S+"cellXfs"), S, "xf"):
        fmt = natural(xf.get("numFmtId", "0"))
        base = natural(xf.get("xfId", "0"))
        require((base < len(base_formats)) if base_formats else base == 0, "missing base style")
        inherited = base_formats[base] if base_formats else 0
        apply = xf.get("applyNumberFormat")
        require(apply in (None, "0", "false", "1", "true"), "invalid applyNumberFormat")
        if apply in ("0", "false"):
            require(fmt == inherited, "ambiguous inherited number format")
        elif apply is None and inherited and inherited != fmt:
            raise ValueError("ambiguous inherited number format")
        if fmt == 0:
            result.append("general")
        elif fmt in (14, 15, 16, 17) or formats.get(fmt, "").lower() in ("yyyy-mm-dd", "yyyy/mm/dd"):
            result.append("date")
        else:
            result.append("unsupported")
    require(result, "empty cell style table")
    return result


def cell_value(cell, formats, strings, year1904):
    require(cell.find(S+"f") is None, "formula at " + cell.get("r", "?"))
    fmt = natural(cell.get("s", "0"))
    require(fmt < len(formats) and formats[fmt] != "unsupported", "unsupported or missing cell style")
    fmt = formats[fmt]
    t = cell.get("t", "n")
    require(set(cell.attrib) <= {"s", "t", "r"}, "unsupported cell attributes")
    children(cell, S, "is v")
    if not len(cell) and t == "n":
        return "blank", None
    if t == "inlineStr":
        require(len(cell) == 1 and fmt == "general", "invalid inline cell")
        return "text", string_value(one(cell, S+"is"))
    val = one(cell, S+"v")
    require(len(cell) == 1 and not len(val) and val.text is not None, "invalid cell value")
    s = val.text
    if t == "s":
        idx = natural(s)
        require(idx < len(strings) and fmt == "general", "invalid shared string cell")
        return "text", strings[idx]
    if t == "b":
        require(s in ("0", "1") and fmt == "general", "invalid boolean")
        return "boolean", s == "1"
    if t == "d":
        require(re.fullmatch(r"\d{4}-\d\d-\d\d", s, re.ASCII), "unsupported ISO date or time")
        return "date", datetime.date.fromisoformat(s).isoformat()
    require(t == "n" and len(s) <= 100 and re.fullmatch(r"[+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[Ee][+-]?[0-9]+)?", s),
            "unsupported literal cell type or numeric value")
    if fmt == "general":
        return "number", s  # Source decimal spelling, without a float round-trip.
    require(re.fullmatch(r"[0-9]{1,7}(?:\.0+)?", s), "unsupported fractional or negative Excel date")
    day = int(s.split(".")[0])
    require(year1904 or day not in (0, 60), "ambiguous Excel 1900 serial date")
    epoch = datetime.date(1904,1,1) if year1904 else datetime.date(1899,12,31)
    day -= int(not year1904 and day > 60)
    return "date", (epoch + datetime.timedelta(days=day)).isoformat()


def worksheet(pkg, part, formats, strings, year1904):
    root = pkg.xml(part, S+"worksheet")
    children(root, S, "sheetData dimension sheetViews sheetFormatPr sheetPr cols pageMargins pageSetup printOptions")
    for default in root.findall(S+"sheetFormatPr"):
        require(default.get("zeroHeight", "0") in ("0", "false"), "hidden default rows")
    for cols in root.findall(S+"cols"):
        for col in children(cols, S, "col"):
            require(col.get("style") is None and col.get("hidden", "0") in ("0","false"), "styled or hidden column")
    cells = []
    prev_row = 0
    for row in children(one(root, S+"sheetData"), S, "row"):
        r = natural(row.get("r"))
        require(r > prev_row and not ({"s", "customFormat"} & row.attrib.keys()) and row.get("hidden", "0") in ("0","false"),
                "ambiguous row address, style or visibility")
        prev_row = r
        prev_col = 0
        for cell in children(row, S, "c"):
            addr = cell.get("r", "")
            match = re.fullmatch(r"([A-Z]{1,3})([1-9][0-9]{0,6})", addr)
            require(match and str(r) == match[2], "invalid cell address")
            col = 0
            for char in match[1]:
                col = col*26 + ord(char)-64
            require(prev_col < col <= 16384, "duplicate or invalid column")
            prev_col = col
            kind, value = cell_value(cell, formats, strings, year1904)
            cells.append({"at": addr, "kind": kind, "value": value})
    return cells


def excel(pkg):
    wb = pkg.xml(pkg.main, S+"workbook")
    children(wb, S, "fileVersion workbookPr bookViews sheets definedNames calcPr workbookProtection")
    for names in wb.findall(S+"definedNames"):
        require(not len(names), "defined names are unsupported")
    props = wb.findall(S+"workbookPr")
    require(len(props) <= 1, "duplicate workbook properties")
    epoch = props[0].get("date1904", "0") if props else "0"
    require(epoch in ("0", "1", "false", "true"), "invalid workbook epoch")
    base, name = posixpath.split(pkg.main)
    relpart = posixpath.join(base, "_rels", name+".rels")
    rels = pkg.relationships.get(relpart, {})
    path = pkg.single_rel(relpart, "styles", optional=True)
    declared_styles = {p for p in pkg.parts if pkg.type_for(p) == CONTENT+"spreadsheetml.styles+xml"}
    require(declared_styles == ({path} if path else set()), "unlinked or ambiguous styles")
    formats = ["general"]
    if path:
        pkg.expect_type(path, "spreadsheetml.styles+xml")
        formats = number_formats(pkg.xml(path, S+"styleSheet"))
    path = pkg.single_rel(relpart, "sharedStrings", optional=True)
    declared_strings = {p for p in pkg.parts if pkg.type_for(p) == CONTENT+"spreadsheetml.sharedStrings+xml"}
    require(declared_strings == ({path} if path else set()), "unlinked or ambiguous strings")
    strings = []
    if path:
        pkg.expect_type(path, "spreadsheetml.sharedStrings+xml")
        strings = [string_value(i) for i in children(pkg.xml(path, S+"sst"), S, "si")]
    sheets = []
    targets = set()
    ids = set()
    names = set()
    cell_count = 0
    for sheet in children(one(wb, S+"sheets"), S, "sheet"):
        name = sheet.get("name", "")
        ident = natural(sheet.get("sheetId"), 999999999)
        require(name and len(name) <= 31 and name.casefold() not in names and ident and ident not in ids
                and sheet.get("state", "visible") == "visible", "ambiguous or hidden sheet")
        names.add(name.casefold())
        ids.add(ident)
        kind, part = rels.get(sheet.get("{"+R+"}id"), (None, None))
        require(kind == R+"/worksheet" and part not in targets, "missing or ambiguous worksheet")
        targets.add(part)
        pkg.expect_type(part, "spreadsheetml.worksheet+xml")
        cells = worksheet(pkg, part, formats, strings, epoch in ("true", "1"))
        cell_count += len(cells)
        require(cell_count <= 32768, "workbook cell limit")
        sheets.append({"sheet": name, "cells": cells})
    declared_sheets = {p for p in pkg.parts if pkg.type_for(p) == CONTENT+"spreadsheetml.worksheet+xml"}
    require(sheets and targets == declared_sheets and len(targets) == sum(t == R+"/worksheet" for t,p in rels.values()),
            "missing or unlisted sheet")
    return {"sheets": sheets}

