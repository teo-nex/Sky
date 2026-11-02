# Ledger report task

Implement `ledger.aggregate.summarize(rows)` and `ledger.cli.main(argv=None)`.
Only those two existing source files may change. Preserve all tests and other files.

Rows contain `currency`, `amount` and `status` strings. Include only status `posted`
after whitespace trimming and case normalization; skip every other status before
examining the other fields. For included rows, trim and uppercase currency, which
must contain exactly three ASCII letters. Parse amounts exactly as decimal,
reject empty, nonfinite or invalid amounts with `ValueError`. Negative amounts
are refunds. Never mutate the input rows.

Return a dictionary sorted by currency with totals formatted as strings to two
decimal places, using decimal ROUND_HALF_UP once after summing. Empty input gives
an empty dictionary. No floating-point arithmetic or third-party dependencies.

The CLI accepts one UTF-8 CSV filename, uses `ledger.reader.read_csv`, and prints
the summary as JSON with currency keys sorted. On a validation error print a useful
message to stderr and exit 2. The success path exits 0. A missing argument should
also exit 2. The CLI must work as `python3 -m ledger.cli path/to/input.csv`.

Check: `python3 -B -m unittest discover -s tests -v`.
