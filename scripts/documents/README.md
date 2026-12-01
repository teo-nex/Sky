# Verified Office inputs for Sky

This optional operator tool converts one literal DOCX or XLSX file into coordinate-bearing UTF-8 JSON. Its commands run locally and use Python 3 and the standard library. Only the operator running the companion needs Python.

From a source checkout, prepare a dedicated work directory and import an original into a new bundle file. Set SKY to your installed launcher path.

```sh
SKY="$HOME/.sky-native/bin/sky-rs"
"$SKY" work --workspace ./office-job --prepare
python3 -B scripts/documents/office.py import ./originals/ledger.xlsx ./ledger.bundle.json
```

Write the job in `./office-job/TASK.md`. Include the expected sheets or headings and the citations the answer should contain. Immediately before running the job, verify the bundle against the current original and emit a fresh file under `Inputs/`.

```sh
python3 -B scripts/documents/office.py verify ./originals/ledger.xlsx ./ledger.bundle.json \
  --emit ./office-job/Inputs/ledger.json &&
  "$SKY" work --workspace ./office-job
```

Use the same commands for a DOCX. For multiple inputs, verify each and chain the commands with `&&` before starting Sky. Keep originals and bundles outside the job's Inputs directory. Supply the intended current source on every verification. A withdrawn or changed source blocks publication. Freshness refers to that read. If an original subsequently changes, use a fresh input directory for the new version.

## What the extract contains

- Word body paragraphs and rectangular tables in document order. P1 denotes the first body paragraph. T1:R2 denotes row two of the first table. Each cell retains its ordered paragraphs, run text, tabs and line breaks. Paragraph numbering, typography and layout are outside this literal representation.
- Excel worksheets in workbook order with their original names and A1 addresses. Empty gaps use no placeholders. Explicit blank cells are marked. Text may be inline or shared, including literal text in rich runs. Booleans have JSON boolean values. Numbers retain their original decimal spelling as strings and carry the number kind.
- Date-only cells use ISO dates. The reader handles explicit date literals and supported serial dates under the workbook's 1900 or 1904 epoch. It accepts built-in date-only formats 14–17 and the exact custom ISO date formats yyyy-mm-dd and yyyy/mm/dd. Fractional dates, fictitious serial 60 and serial zero under the 1900 epoch fail. Unknown cell styles, inherited format ambiguities, times, formulas and errors fail even when a cached value exists.
- Each extract carries its source basename and source SHA-256. The bundle contains the extract, the manifest with the source and extract hashes, and the SHA-256 of the manifest. Hashes of JSON objects use UTF-8, sorted keys, two-space indentation, literal Unicode and one trailing LF. Verification rebuilds the bundle and compares all bytes before emitting a standalone extract. The hashes provide integrity and version checks. Authenticity depends on the operator supplying the intended original.

## Supported scope and limits

The reader handles small transitional OOXML packages. It rejects external relationships, macro-enabled main document types, ambiguous parts, unsupported XML, fields and tracked text in the Word body, merged cells, hidden worksheets, styled or hidden spreadsheet rows and columns, and workbooks with defined names. Unused ancillary parts such as metadata and thumbnails contribute no text. Word headers, comments, footnotes, embedded objects, images, style-derived text and charts are outside the extraction scope. A valid workbook may legitimately omit a sheet required by a particular task. Check task-specific completeness in the job's acceptance criteria.

Limits per source are 8 MiB of ZIP bytes, 256 members, 2 MiB per uncompressed member and 12 MiB across declared members. Each parsed XML part allows 40,000 elements and 64 levels. Workbooks allow 32,768 explicit cells. UTF-8 extracts are limited to 8 MiB and the nested bundle to 8 MiB plus 4 KiB. ZIP64, encryption, archive comments, DTDs and processing instructions are outside this profile.

Outputs require a new name in an existing operator-owned directory on a filesystem that supports hard links. Publication links a completed temporary file into place atomically. An existing output, including a symlink, causes failure. Cancellation before publication leaves the requested output absent. An abrupt process kill can leave a private temporary file. The tool reads archive members in memory and never expands paths onto disk.

Run the standalone test suite from the checkout.

```sh
python3 -B -m unittest discover -s scripts/documents -p test_office.py
```
