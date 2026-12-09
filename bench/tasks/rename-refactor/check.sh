#!/usr/bin/env bash
set -euo pipefail
if grep -rnwE 'calc' --include='*.py' . ; then echo "references to calc remain"; exit 1; fi
python3 -m unittest -q test_billing 2>&1
python3 - <<'PY'
import billing.money as m
assert not hasattr(m, "calc"), "alias calc still exists"
assert m.compute_total([(3, 2.5)], tax_rate=0.2) == 9.0
from billing.report import monthly_report
assert monthly_report({"x": [(2, 2)]})["grand_total"] == 4.0
PY
