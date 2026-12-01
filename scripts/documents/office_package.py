"""Bounded ZIP/XML reader for the literal Office import profile."""
import io
import posixpath
import re
import struct
import zipfile
import xml.etree.ElementTree as ET

MIB = 1024 * 1024
MAX_SOURCE = 8 * MIB
MAX_XML = 2 * MIB
MAX_TOTAL = 12 * MIB
MAX_PARTS = 256
S = "{http://schemas.openxmlformats.org/spreadsheetml/2006/main}"
W = "{http://schemas.openxmlformats.org/wordprocessingml/2006/main}"
R = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
PR = "{http://schemas.openxmlformats.org/package/2006/relationships}"
CT = "{http://schemas.openxmlformats.org/package/2006/content-types}"
CONTENT = "application/vnd.openxmlformats-officedocument."


class Unsupported(ValueError):
    pass


def require(ok, message):
    if not ok:
        raise Unsupported(message)


def one(node, tag):
    nodes = node.findall(tag)
    require(len(nodes) == 1, "expected exactly one " + tag)
    return nodes[0]


def children(node, ns, names):
    allowed = {ns + name for name in names.split()}
    for child in node:
        require(child.tag in allowed, "unsupported XML element " + child.tag)
    return list(node)


class LimitedTree(ET.TreeBuilder):
    def __init__(self):
        super().__init__()
        self.depth = self.nodes = 0

    def start(self, tag, attrib):
        self.depth += 1
        self.nodes += 1
        require(self.depth <= 64 and self.nodes <= 40000, "XML complexity limit")
        return super().start(tag, attrib)

    def end(self, tag):
        self.depth -= 1
        return super().end(tag)

    def doctype(self, *args):
        raise Unsupported("DTD is unsupported")

    def pi(self, *args):
        raise Unsupported("processing instructions are unsupported")


def bounded_directory(data):
    # Reject ZIP64/multi-disk/preambles/comments. Count actual central records
    # before ZipFile allocates a ZipInfo for each one.
    require(len(data) >= 22 and data[-22:-18] == b"PK\x05\x06", "unsupported ZIP footer")
    require(data[-42:-38] != b"PK\x06\x07", "ZIP64 is unsupported")
    disk, start, here, count, size, offset, comment = struct.unpack_from("<4H2IH", data, len(data) - 18)
    end = len(data) - 22
    require(disk == start == comment == 0 and 0 < here == count <= MAX_PARTS
            and offset + size == end and data.startswith(b"PK\x03\x04"), "unsupported ZIP directory")
    for _ in range(count):
        require(offset + 46 <= end and data[offset:offset+4] == b"PK\x01\x02", "invalid ZIP directory")
        name, extra, note = struct.unpack_from("<3H", data, offset + 28)
        require(0 < name <= 256, "invalid member name length")
        offset += 46 + name + extra + note
    require(offset == end, "inconsistent ZIP directory")


class Package:
    def __init__(self, data, kind):
        bounded_directory(data)
        self.archive = zipfile.ZipFile(io.BytesIO(data))
        self.parts = set()
        names = set()
        total = 0
        for item in self.archive.infolist():
            name = item.orig_filename
            require(name.isascii() and all(re.fullmatch(r"[a-zA-Z0-9_\[\].-]+", p) and p not in (".", "..")
                                           for p in name.rstrip("/").split("/")), "unsafe member name")
            key = name.rstrip("/").lower()
            require(key not in names and name == item.filename, "duplicate or ambiguous ZIP member")
            names.add(key)
            total += item.file_size
            require(not (item.flag_bits & 1) and item.compress_type in (0, 8)
                    and item.file_size <= MAX_XML and total <= MAX_TOTAL, "unsupported ZIP member or size")
            if not item.is_dir():
                self.parts.add(name)
        self.types = {}
        self.defaults = {}
        for node in children(self.xml("[Content_Types].xml", CT+"Types"), CT, "Default Override"):
            typ = node.get("ContentType", "")
            require(typ and not any(s in typ.lower() for s in ("macroenabled", "vbaproject", "activex", "oleobject")),
                    "unsupported active content")
            if node.tag == CT+"Override":
                part = node.get("PartName", "")
                require(part.startswith("/") and part[1:] in self.parts and part not in self.types,
                        "invalid content type override")
                self.types[part] = typ
            else:
                ext = node.get("Extension", "").lower()
                require(ext and ext not in self.defaults, "invalid content type default")
                self.defaults[ext] = typ
        self.relationships = {}
        for part in self.parts:
            if part.endswith(".rels"):
                require(self.type_for(part) == "application/vnd.openxmlformats-package.relationships+xml",
                        "mismatched relationship content type")
                self.relationships[part] = self.read_rels(part)
        self.main = self.single_rel("_rels/.rels", "officeDocument")
        main_type = {"docx": "wordprocessingml.document.main+xml", "xlsx": "spreadsheetml.sheet.main+xml"}[kind]
        self.expect_type(self.main, main_type)
        primary = {"/" + self.main}
        require({p for p,t in self.types.items() if t.endswith(".main+xml")} == primary,
                "ambiguous main document types")

    def xml(self, part, tag):
        require(part in self.parts, "missing part " + part)
        with self.archive.open(part) as stream:
            data = stream.read(MAX_XML + 1)
        node = ET.fromstring(data, parser=ET.XMLParser(target=LimitedTree()))
        require(node.tag == tag, "unexpected XML root in " + part)
        return node

    def type_for(self, part):
        return self.types.get("/"+part, self.defaults.get(part.rsplit(".", 1)[-1].lower()))

    def expect_type(self, part, suffix):
        require(self.type_for(part) == CONTENT + suffix, "mismatched content type for " + part)

    def read_rels(self, part):
        root = self.xml(part, PR+"Relationships")
        base, relname = posixpath.split(part)
        require(posixpath.basename(base) == "_rels", "invalid relationship part")
        parent = posixpath.dirname(base)
        require(part == "_rels/.rels" or posixpath.join(parent, relname[:-5]) in self.parts,
                "orphan relationship part")
        result = {}
        for rel in children(root, PR, "Relationship"):
            key, kind, target = (rel.get(k, "") for k in ("Id", "Type", "Target"))
            require(key and key not in result and kind and rel.get("TargetMode", "Internal") == "Internal"
                    and re.fullmatch(r"/?[\w./-]+", target, re.ASCII) and "//" not in target, "unsafe relationship")
            resolved = posixpath.normpath(target[1:] if target.startswith("/") else posixpath.join(parent, target))
            require(resolved in self.parts, "missing relationship target " + resolved)
            result[key] = (kind, resolved)
        return result

    def single_rel(self, part, kind, optional=False):
        matches = [p for t,p in self.relationships.get(part, {}).values() if t == R+"/"+kind]
        require(len(matches) == 1 or (optional and not matches), "missing or duplicate " + kind)
        return matches[0] if matches else None

