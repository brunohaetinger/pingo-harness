import csv, json, sys
from collections import defaultdict
units = defaultdict(int); rev = defaultdict(float); prod = defaultdict(float)
for r in csv.DictReader(open(sys.argv[1])):
    try:
        u = int(r["units"])
    except ValueError:
        continue
    p = float(r["unit_price"])
    units[r["region"]] += u; rev[r["region"]] += u * p; prod[r["product"]] += u * p
print(json.dumps({"regions": {k: {"units": units[k], "revenue": round(rev[k], 2)} for k in units},
                  "top_product": max(prod, key=prod.get)}))
