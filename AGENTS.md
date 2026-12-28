# Agent Instructions

Read `CONSTRAINTS.md` and `SPEC.md` before writing code. Do not weaken `CONSTRAINTS.md` to make a change pass.

## Workflow
- Follow `adlc-loop` stages: Spec -> Plan -> Build (TDD) -> 3-Tier Verify (`adlc-gate`) -> Review & Human Approval -> Feedback Loop.
- Keep `.aiboard/aiboard.db` and runtime logs out of git commits.
- Never promote an `[RSI]` proposal or modify `.aiboard/harness/` without explicit human approval.
