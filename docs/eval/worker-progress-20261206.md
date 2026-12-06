# Worker progress and cancellation pilot

The production report covered 40 Windows delegations with a DeepSeek Flash worker. Seven ended around 180 seconds. Subsequent client and worker logs identify the cause of one cancellation (run-40). An LF replacement failed against CRLF JSON. Further edits, searches and computation continued until the calling client cancelled at its three-minute deadline. The run lasted 180.313 seconds. The other six cancellations remain unattributed. The experiments below isolate three observable mechanisms.

## Controlled MCP replay

On Linux the stock 4.8.9 binary completed twelve identical reads of one JSON file and issued a thirteenth model request. The test client cancelled that request as its experimental stopping rule. The patched Linux and Windows binaries stopped after the fourth identical read with `NO_READ_PROGRESS`, before a fifth model request. This is a failed task with bounded spending. Reading a different page or changed content resets the sequence. Ordinary multi-file exploration and intervening edits fall outside this guard.

Both patched platforms returned `cancel_source=mcp_client` for an explicit protocol cancellation during a model request. This identifies the channel. The calling client can use the same channel for a user action or its own timer. Server shutdown markers use `server_shutdown`; unrecognized or older markers yield `unknown`.

The stock tool schema had no description for `checks`. The patched schema shown by MCP describes executable commands, gives a Python command as an example, and directs prose criteria to `task`. Passing prose to Docker still triggered `CHECK_EXECUTABLE_MISSING` before inference in both versions. The change improves guidance and the recovery message. It does not show how often a real parent will form a valid request.

## Model-backed JSON edits

Each binary ran the same two synthetic tasks per OS through OmniRoute with Luna 6 at high effort, using Docker and the native CLI. Each run started with the same two-field JSON document. The tasks changed one boolean or one integer. An independent comparison checked both fields in the delivered file. No parent model ran. The release ran boolean then integer; the patch ran integer then boolean. One observation per task, version and OS.

| OS | Version | Task | Pass | Model calls | Input | Cached input | Output | Seconds | API-equivalent USD |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Linux | release | boolean | yes | 2 | 4024 | 3456 | 85 | 10.16 | 0.00013386 |
| Linux | release | numeric | yes | 2 | 4042 | 3456 | 58 | 8.53 | 0.00012216 |
| Linux | patch | numeric | yes | 3 | 6165 | 5248 | 82 | 6.74 | 0.00018518 |
| Linux | patch | boolean | yes | 2 | 4024 | 3456 | 83 | 9.73 | 0.00013286 |
| Windows | release | boolean | yes | 2 | 4024 | 3584 | 114 | 10.67 | 0.00013684 |
| Windows | release | numeric | yes | 3 | 6165 | 5120 | 97 | 10.92 | 0.00020420 |
| Windows | patch | numeric | yes | 2 | 4042 | 3712 | 130 | 10.82 | 0.00013512 |
| Windows | patch | boolean | yes | 2 | 4024 | 3456 | 79 | 9.97 | 0.00013086 |

Costs use the release study's fixed USD rates per million tokens: 0.10 for uncached input, 0.01 for cached input and 0.50 for output. Input includes cached reads. The provider did not report cache writes. These are comparison estimates; they do not measure subscription charges. See the [4.8.9 pricing method](https://github.com/teo-nex/Sky/releases/download/v0.1.0-beta.4.8.9/BENCHMARK.ru.md).

All eight delivered candidates passed. The patched worker used an extra model call on Linux and one fewer on Windows. The live sample does not establish a general cost or timing improvement or reproduce the tester’s seven cancellations. The replay verifies bounded spending only for the specific repeated-read pattern.

The tester subsequently traced all 21 successful candidates to the working projects. Seventeen were copied directly and four were incorporated with parent edits. None were discarded.
