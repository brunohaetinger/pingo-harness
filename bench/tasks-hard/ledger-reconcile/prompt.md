Write `reconcile.py` so that `python3 reconcile.py bank.csv ledger.csv out.json` reconciles a bank export against
our accounting ledger and writes a JSON report. The two sample files are in this directory; the script must work
on any files in the same formats.

**bank.csv** (exported by a European bank): `;`-separated, header `id;date;description;amount;type`.
Dates are `DD.MM.YYYY`. Amounts use `.` for thousands and `,` for decimals (`1.234,56`) and are always positive;
`type` is `D` (debit, money out) or `C` (credit, money in), case-insensitive. Fields may have surrounding spaces,
and the file may start with a UTF-8 byte-order mark.

**ledger.csv**: standard CSV (`,`-separated, `"`-quoted), header `ref,date,memo,amount`. Dates are `YYYY-MM-DD`.
Amounts use `,` for thousands and `.` for decimals (`-1,234.56`, `12.5`, `300`); negative means money out.

Work in integer cents, with money out negative on both sides.

**Matching**: take ledger entries in order of (date, ref). For each, the candidates are the bank transactions
not yet matched that have exactly the same signed amount and a date at most 2 days away (either direction).
Pick the candidate with the smallest absolute day difference, then the earliest bank date, then the smallest bank
id (string order). If there is no candidate, the ledger entry stays unmatched.

**Invalid rows**: a data row whose date or amount cannot be parsed (or whose type is not D/C) is skipped and reported
as an error; blank lines are ignored. Line numbers are 1-based physical line numbers of the file, header = line 1.

**Output** (`out.json`):
```json
{
  "matched": [["<ledger ref>", "<bank id>"], ...],      // in matching order
  "unmatched_ledger": ["<ref>", ...],                   // sorted
  "unmatched_bank": ["<id>", ...],                      // sorted
  "errors": [{"file": "bank" | "ledger", "line": 7}, ...],  // bank first, then ledger, each by line
  "totals": {"ledger_cents": 0, "bank_cents": 0, "difference_cents": 0}
}
```
Totals cover valid rows only; `difference_cents` is `ledger_cents - bank_cents`. Use only the standard library.
