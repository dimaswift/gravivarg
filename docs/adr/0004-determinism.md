# ADR 0004: Bit-exact determinism across native and wasm

Status: accepted (2026-12-03)

Required for replays, rollback, agent repro (snapshot + steps), desync detection and golden
tests. rapier2d with `enhanced-determinism` (glam scalar + libm) proved bit-identical native vs
wasm in the spike, including snapshot restore continuation. Rules in ARCHITECTURE §14; every
subsystem has a golden-hash test run natively and under node.
