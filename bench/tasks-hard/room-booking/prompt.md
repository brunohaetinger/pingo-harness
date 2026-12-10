rooms.py manages meeting-room bookings for one day; times are minutes since midnight and a booking covers
[start, end). Users report three problems:

1. Back-to-back meetings are rejected: booking 10:00–11:00 and then 11:00–12:00 in the same room fails.
2. `free_slots` sometimes lists time that is actually booked, or misses free time, when meetings were booked
   in a different order than they occur.
3. After cancelling a meeting, cancelling or looking up another meeting sometimes affects the wrong one.

Find and fix the causes. Keep the public API (`Calendar`, `book`, `cancel`, `get`, `free_slots`) and its
documented behaviour unchanged; the existing tests must keep passing.
