# Changes for review

Two fixes to the standalone client, one new diagnostic command, and a recorded
evaluation. All work is on `ws/design-screens-eval`, based on `main` at
`a7806c4`.

## 1. `verify-image` - prove a check image has the tools a policy declares

**Problem.** `prepare-image` builds an image but never sees `policy.checks`: a
policy belongs to a project and is created later. The only proof that an image
carries, say, `npm`, came from the run's own pre-flight probe, which fires
*after* the task is admitted. On a real project that means discovering the gap
one build-and-retry cycle at a time, or spending model budget before learning
that a mandatory check tool is absent.

**Change.** A separate operator command, not a flag on `prepare-image`, so the
build action keeps a single responsibility:

```sh
sky-rs verify-image --image sky-project:beta2 \
  --check "cargo test --offline" --check "npm test"
```

It reuses `container_engine::missing_check_executable` - the same probe a run
performs - against a temporary engine profile pinned to the image under test.
One source of truth for what "the image provides" means, so a passing result
here matches what a run will observe. The acceptance commands themselves are
never executed.

Exit `0` when every executable resolves; `1` with `CHECK_EXECUTABLE_MISSING`,
`check_id`, `executable`, `affected_checks` and `next_step` when one does not
(`affected_checks` groups every declared check hitting the same tool, so a
multi-check policy is diagnosed in one pass); `2` for usage or image errors.

## 2. The per-response output budget was hardcoded

**Problem.** `max_output_tokens` was pinned to `12000` in two independent
places, and could not be raised at all - a config with `12001` was rejected as
`INVALID_CONFIG`. There was no legitimate way to change it.

This matters because the ceiling bounds a *single model response*, and a
reasoning model charges its thinking against the same budget. Telemetry from a
failing run showed `output_tokens` at the 12000 ceiling with `reasoning_tokens`
around 6900: roughly 57% of the reply budget went to reasoning, and what
remained could not hold the deliverable. The worker was producing valid work and
the run ended as `OUTPUT_LIMIT` with no signal that the ceiling, not the task,
was the limit.

**Change.** One `MAX_OUTPUT_TOKENS_CEILING` constant (64000) is now the single
source of truth, shared by the config parser and the model catalog so they
cannot drift apart. The default deliberately stays at `12000`.

Operators can set it two ways:

```sh
sky-rs setup --max-output-tokens 40000      # fresh install
sky-rs config --max-output-tokens 32000     # existing install, in place
```

`config` exists because `setup` is one-shot by design - the model, engine and
image are meant to be fixed so a run cannot silently change what it spends or
where it executes. A tuning limit is a different kind of setting, so the new
command exposes only that field and carries everything else through untouched.

The write re-parses the file through the normal loader before committing, so an
accepted value is one `run` would also accept, and it goes to a sibling file
then renames over the original - a crash mid-write leaves either the old config
or the new one, never a truncated one. An out-of-range value is rejected and the
file is left byte-identical.

## 3. Documentation

`docs/sky-rs-port.md` gains a section on the output budget: what
`max_output_tokens` actually bounds, how to tell a budget failure from a genuine
task failure by reading `events.jsonl`, both ways to change it, and why the
default did not move.

## 4. Recorded evaluation

`docs/eval/design-screens-20261204.md` records a comparison of this worker
against DSH subagents on the same text specifications. Results only - the
generated pages are not committed.

Headline, stated without the rework:

| Arm | Tokens |
| --- | ---: |
| Sky worker, 20 runs | 1.01 M |
| Subagents, clean set | 267 M |

The report also records, at length, what the comparison **does not** show:

- Subagent token counts include roughly 249 M of rework caused by defects in the
  specifications I wrote and by two agents sharing output paths. The raw figure
  was 516 M; only the clean set is comparable.
- Sky's `passed` means the declared check exited zero. It says nothing about
  whether the delivered page looks correct. The worker cannot inspect visual
  output, and the tool does not claim to.
- Visual work was outside what this evaluation can usefully measure, so the
  useful conclusion is narrow: for deliverables whose correctness is
  text-checkable, the worker is the cheaper path by two orders of magnitude.

The report also documents the defects found in my own test inputs, because they
are the reason the first pass of results was discarded.
