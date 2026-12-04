# Sky vs subagents - Design Screens batch

## Scope

20 reference cards were turned into text specifications (10 gradient
palette cards, 10 design-system showcase sheets). The same specs were
given to two runners.

| Arm | Runner | Tasks |
| --- | --- | --- |
| Sky | `sky-rs` worker, DeepSeek v4.1 Flash, Docker check image | 20/20 |
| Subagents | DSH children, same model, same specs | 20/20 |

## Sky results

| Task | Input | Output | Total |
| --- | ---: | ---: | ---: |
| `design-01` *(re-run)* | 29,589 | 22,074 | 51,663 |
| `design-02` | 13,723 | 22,199 | 35,922 |
| `design-03` | 36,260 | 32,387 | 68,647 |
| `design-04` | 34,620 | 21,166 | 55,786 |
| `design-05` | 58,519 | 24,224 | 82,743 |
| `design-06` *(re-run)* | 175,369 | 34,543 | 209,912 |
| `design-07` | 38,130 | 22,509 | 60,639 |
| `design-08` *(re-run)* | 29,862 | 36,766 | 66,628 |
| `design-09` | 18,832 | 19,005 | 37,837 |
| `design-10` | 48,261 | 25,555 | 73,816 |
| `gradient-01` *(re-run)* | 12,310 | 8,027 | 20,337 |
| `gradient-02` | 7,841 | 9,737 | 17,578 |
| `gradient-03` | 24,579 | 16,473 | 41,052 |
| `gradient-04` | 32,491 | 10,333 | 42,824 |
| `gradient-05` | 26,493 | 27,147 | 53,640 |
| `gradient-06` | 16,953 | 7,342 | 24,295 |
| `gradient-07` | 17,227 | 17,900 | 35,127 |
| `gradient-08` | 22,063 | 18,162 | 40,225 |
| `gradient-09` | 12,289 | 19,502 | 31,791 |
| `gradient-10` | 7,781 | 4,726 | 12,507 |
| **Total** | | | **1,062,969** |

First pass: 16/20 succeeded, 900,207 tokens spent.
After the re-run of the four failures: 20/20, 1,062,969 tokens.
Counting the wasted first pass too, the batch cost 1,248,747.

## Subagent results

20 self-contained pages were produced:

| Task | Bytes |
| --- | ---: |
| `design-01` | 47,239 |
| `design-02` | 38,842 |
| `design-03` | 42,616 |
| `design-04` | 27,342 |
| `design-05` | 27,386 |
| `design-06` | 28,800 |
| `design-07` | 39,788 |
| `design-08` | 28,688 |
| `design-09` | 35,004 |
| `design-10` | 40,298 |
| `gradient-01` | 11,917 |
| `gradient-02` | 12,688 |
| `gradient-03` | 14,226 |
| `gradient-04` | 13,573 |
| `gradient-05` | 13,564 |
| `gradient-06` | 13,598 |
| `gradient-07` | 12,933 |
| `gradient-08` | 13,306 |

Per-task token counts for this arm are **not available**. DSH does not
expose per-child token usage to this session, so any figure here would be
an estimate presented as a measurement. The comparison below is therefore
qualitative on spend and quantitative on output.

## Findings

### A real Sky bug, found and fixed

Three of the four first-pass failures were `OUTPUT_LIMIT`, not bad work.
The run telemetry shows `output_tokens` pinned at the 12000 ceiling with
`reasoning_tokens` around 6900 - roughly 57% of the reply budget went to
reasoning, leaving too little to emit a 25-40 KB HTML file. The worker was
producing a valid file and Sky cut it off.

The ceiling was hardcoded in two places and could not be raised at all.
Fixed in `d9b4c55`: one `MAX_OUTPUT_TOKENS_CEILING` constant (64000) shared
by the config parser and the model catalog, plus `setup --max-output-tokens`.
The default stays at 12000 so nothing changes silently.

Re-running those four tasks against the same endpoint returned 4/4
succeeded, so the diagnosis is confirmed rather than inferred.

### The fourth failure

`gradient-01` ended as `PROTOCOL_ERROR` on turn 3: the provider returned an
error event with empty usage. Sky does not retry that shape, although it
does retry DNS/TCP/TLS failures. This did not reproduce on re-run. Left
unfixed deliberately - I could not reproduce it reliably enough to know
whether a retry would help or would mask a real error.

### Difference in what the two arms could verify

The subagents drove a headless browser while building. They caught real
defects in their own output: a dark-on-dark block that rendered invisible,
a wordmark colliding with a label at 1440px, and malformed logo shapes.
They also measured the reference JPEG to calibrate type sizes.

The Sky worker has none of that. Its checks are text-level, so `passed`
means the file exists and the declared command exited 0 - not that the page
looks right. This is the documented boundary of the tool, not a defect, but
it is the main reason the two arms are not interchangeable.

### Token accounting

Sky's figures are the provider's own reported counts. Cache hits are
reported separately and are not double counted here.

The subagent arm has no meter. A defensible comparison of spend between the
two would need instrumentation on the DSH side that this session does not
have. What can be said without inventing numbers: Sky burned
1,062,969 tokens for 20 pages, and the largest single task
(`design-06` re-run) spent 209,912 tokens because the worker looped before
settling.

