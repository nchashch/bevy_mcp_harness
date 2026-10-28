# Bug reports

Every reproducible defect found in this repository — by fuzzing, property tests, QA
sessions or agents — gets a numbered, dated report here, pinned to the exact code
state it was found in. Reports are retained forever, even after the fix (fixed
reports are marked `Fixed` in place); see
[`docs/agents/skills/bugreport.md`](../skills/bugreport.md) for the format and the
numbering rules.

## Ledger

| Bug | Summary | Status |
|---|---|---|
| [bug_0001](./bug_0001.md) | Mocked-pointer clicks intermittently deadlock the whole app loop (BRP goes silent) | Open |
