`python3 report.py events.csv` prints a per-user session report from an event log. Its output is correct, but it
is far too slow: on our production log (about 200,000 events from ~50 users) it does not finish in reasonable time.

Make it fast: a 200,000-event log must be processed in under 3 seconds on a normal machine. The output must stay
byte-for-byte identical to what the current implementation prints, for any valid input (not just the sample file),
and the command line must not change. Use only the Python standard library.
