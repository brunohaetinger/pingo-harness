"""Meeting-room bookings for a single day. Times are minutes since midnight;
a booking covers the half-open interval [start, end)."""


class BookingError(Exception):
    pass


class Calendar:
    def __init__(self):
        self._bookings = []  # list of dicts: id, room, start, end, title
        self._next_id = 1

    def book(self, room: str, start: int, end: int, title: str = "") -> int:
        """Book `room` for [start, end). Returns the new booking id.
        Raises BookingError if the interval is empty/invalid or overlaps an existing booking."""
        if not (0 <= start < end <= 24 * 60):
            raise BookingError("invalid interval")
        for b in self._bookings:
            if b["room"] == room and start < b["end"] and b["start"] < end:
                raise BookingError(f"overlaps booking {b['id']}")
        booking_id = self._next_id
        self._next_id += 1
        self._bookings.append({"id": booking_id, "room": room, "start": start, "end": end, "title": title})
        return booking_id

    def get(self, booking_id: int) -> dict:
        """Return a copy of the booking with this id. Raises KeyError if there is none."""
        for b in self._bookings:
            if b["id"] == booking_id:
                return dict(b)
        raise KeyError(booking_id)

    def cancel(self, booking_id: int) -> None:
        """Cancel the booking with this id. Raises KeyError if there is none."""
        self.get(booking_id)
        self._bookings = [b for b in self._bookings if b["id"] != booking_id]

    def free_slots(self, room: str, day_start: int, day_end: int, min_len: int = 1) -> list:
        """Free intervals [(start, end), ...] of `room` within [day_start, day_end), in order,
        keeping only those at least `min_len` minutes long."""
        slots, cursor = [], day_start
        for b in sorted(self._bookings, key=lambda b: b["start"]):
            if b["room"] != room or b["end"] <= day_start or b["start"] >= day_end:
                continue
            if b["start"] > cursor:
                slots.append((cursor, min(b["start"], day_end)))
            cursor = max(cursor, b["end"])
        if cursor < day_end:
            slots.append((cursor, day_end))
        return [(s, e) for s, e in slots if e - s >= min_len and s < e]
