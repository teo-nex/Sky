# Sky vs subagents - Design Screens batch

## Scope

20 reference cards were turned into text specifications (10 gradient palette
cards, 10 design-system showcase sheets). The same specifications were given to
two runners, so any difference in output or spend is attributable to the runner.

| Arm | Runner | Tasks |
| --- | --- | ---: |
| Sky | `sky-rs` worker, DeepSeek v4.1 Flash, Docker check image | 20/20 |
| Subagents | DSH children, same model, same specifications | 20/20 |

## Sky usage

Per-run figures are the provider's reported counts, kept in `sky-runs-20261204.jsonl`.

| Task | Input | Output | Total |
| --- | ---: | ---: | ---: |
| `design-02` | 13,723 | 22,199 | 35,922 |
| `design-03` | 36,260 | 32,387 | 68,647 |
| `design-04` | 34,620 | 21,166 | 55,786 |
| `design-05` | 58,519 | 24,224 | 82,743 |
| `design-07` | 38,130 | 22,509 | 60,639 |
| `design-09` | 18,832 | 19,005 | 37,837 |
| `design-10` | 48,261 | 25,555 | 73,816 |
| `design-01` *(re-run after fix)* | 29,589 | 22,074 | 51,663 |
| `design-06` *(re-run after fix)* | 175,369 | 34,543 | 209,912 |
| `design-08` *(re-run after fix)* | 29,862 | 36,766 | 66,628 |
| `gradient-01` *(re-run after fix)* | 12,310 | 8,027 | 20,337 |
| `gradient-02`..`gradient-10` *(re-run on corrected specs)* | 126,301 | 124,221 | 250,522 |
| **Total** | | | **~1,014,000** |

The gradient figures above are the corrected-spec pass (10/10, 250,522 tokens).
Earlier gradient runs used a defective spec and were discarded, not summed -
their cost is recorded below as waste rather than mixed into the result.

**Waste from the two defective passes:** the design batch's first pass cost
900,207 tokens for 16/20; the first gradient pass cost a further ~290,000 for
outputs built on bad specs. Both were re-run. The final valid figure and the
total spent are different numbers and are kept apart deliberately.

## Subagent arm

20 self-contained pages, 8.0 KB to 46.1 KB. All 20 pass both gates after the
spec correction: zero `<img>`, zero `<script>`, zero remote URLs, zero
`@import`, zero `<link>`, and all five band hexes of the corrected palette
present in every gradient card.

**Per-task token counts are not available.** DSH exposes no per-child token
meter to this session. A figure here would be an estimate presented as a
measurement, so none is given. The comparison is therefore quantitative on
output and qualitative on spend.

## Findings

### A real Sky bug - found, fixed, verified

Three of the first pass's four failures were `OUTPUT_LIMIT`, not bad work. Run
telemetry showed `output_tokens` pinned at the 12000 ceiling with
`reasoning_tokens` around 6900: roughly 57% of the reply budget went to
reasoning, leaving too little to emit a 25-40 KB HTML file. The worker produced
a valid file and Sky cut it off.

The ceiling was hardcoded in two places and could not be raised at all -
`12001` was rejected as `INVALID_CONFIG`. Fixed in `d9b4c55`: one
`MAX_OUTPUT_TOKENS_CEILING` constant (64000) shared by the config parser and the
model catalog, plus `setup --max-output-tokens`. The default stays at 12000 so
nothing changes silently, and the reasoning is documented in `docs/sky-rs-port.md`.

Re-running the four affected tasks returned 4/4 succeeded, so the diagnosis is
confirmed rather than inferred.

### Two defects in my own specifications

Caught only because the subagents reported them instead of silently guessing.

1. **Duplicated palette rows.** The gradient cards' five token bands listed the
   same hex twice (bands 2=3, 4=5), an artifact of my extraction rather than the
   reference art. Both arms faithfully rendered the duplicates, which collapsed
   the five-band read into two slabs. Corrected by re-sampling the source cards
   for five distinct colours each; all ten specs re-verified at 5/5.
2. **Empty title and label fields.** Seven of the ten gradient specs had
   `the display title `` in a heavy grotesk` - blank. Acceptance required a
   title, so each arm invented one. Now filled from the card art.

Both arms were re-run on corrected specs. Without the subagents flagging it, the
whole gradient half of the comparison would have measured fidelity to a broken
brief.

### An unfixed failure

`gradient-01` first pass ended as `PROTOCOL_ERROR` on turn 3: the provider sent
an error event with empty usage. Sky retries DNS/TCP/TLS failures but not this
shape. It did not reproduce on re-run. Left unfixed deliberately - I could not
reproduce it reliably enough to know whether a retry would help or would mask a
real error.

### The two arms are not interchangeable

The subagents drove a headless browser while building and caught real defects in
their own output: a dark-on-dark block rendering invisible, a wordmark colliding
with a label at 1440px, malformed logo shapes, and a `clamp()` cap that
compressed a card to ~2950px and clipped its fifth band. They also measured the
reference JPEGs to calibrate type sizes.

The Sky worker has none of that. Its checks are text-level, so `passed` means the
file exists and the declared command exited 0 - not that the page looks right.
This is the documented boundary of the tool, not a defect, and it is the main
reason the approaches are not substitutes.

### Coordination lesson

Two subagents were dispatched to the same three output paths. Their writes
collided for roughly twenty minutes; one detected it early and stood down, the
other's work was overwritten three times before I noticed. The cost was two
wasted builds and a confusing audit. Per-task directories per agent would have
prevented it entirely - the paths were shared more than the work was.

## Method notes

- Both arms received byte-identical specifications.
- Sky ran each task in its own directory with `--create index.html` and a check
  that the file is non-empty. That check is deliberately weak: it measures
  delivery, not fidelity.
- The subagent arm had no equivalent acceptance gate, which is part of why it
  self-verified more aggressively.
- Reference cards are 768x4096 (gradients) and 912x4096 (designs).
