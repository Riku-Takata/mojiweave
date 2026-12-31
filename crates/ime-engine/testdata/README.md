# Offline IME regression checks

For keystroke replay, known mismatches and optional model checks, see
[the conversion quality guide](../../../docs/quality.md).

Each row in `composition.tsv` records one key and the expected preedit text after
that key. Workspace tests check the engine with a miniature dictionary and replay
the same updates over a Windows named pipe up to the TSF edit action. Windows CI
also checks the underline attributes for input and the active clause.

Use only synthetic inputs. Each row in `conversion.tsv` has four tab-separated fields
(group, romaji, expected candidate, maximum one-based rank). Add a row for each
acceptable ranking requirement. Multiple rows for the same input check homophones.
The fixture uses a sorted miniature dictionary and empty model results. Top-1 and
top-3 count rows, including alternative targets. They measure local fallback and
ranking, not real-world model accuracy. Each row must meet its rank limit.

Run from the repository root:

```sh
cargo test --locked -p ime-engine offline_conversion_quality -- --nocapture
cargo test --locked -p ime-engine bulk_
cargo test --release --locked -p ime-engine latency -- --ignored --nocapture --test-threads=1
python scripts/compare_latency.py /path/to/another/mojiweave/checkout
```

The comparison alternates three release runs per checkout, excluding 20 warmups
before each 200-sample run. It compares median P50, P95 and P99 for typing four
keys and returning from Enter. A regression requires both more than 2x the base
duration and an increase over 100, 250 or 1000 µs respectively. These initial
limits tolerate runner noise. Pull requests compare with their base, main pushes
with the previous head, and manual runs use the selected revision as a control.

The writer barrier runs outside the Enter timer, before the next sample.
`enter_through_flush` includes that wait. Separate phase tests measure profile
learning plus serialization, training log append, and the SQLite transaction.
None of these tests measures UI rendering, network inference or power-loss durability.

The in-memory profile changes immediately. A single worker consumes up to 128 queued
writes in FIFO order. A full queue can delay the caller. Dropping the engine drains
the queue, but terminating the process forcibly can lose pending records. Only the
SQLite writes share a transaction.
