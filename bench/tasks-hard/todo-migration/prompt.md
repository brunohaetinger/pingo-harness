Extend the `todo` package (a small to-do list CLI, `python3 -m todo --file PATH <command>`) with priorities and due
dates, keeping users' existing files working.

1. **Fields.** Every item gets a `priority` (`low`, `normal` or `high`; default `normal`) and an optional `due` date
   (`YYYY-MM-DD`, or none).
2. **Commands.**
   - `add TEXT [--priority P] [--due DATE]`
   - `edit ID [--text TEXT] [--priority P] [--due DATE|none]` changes only the given fields (`--due none` clears the
     date) and prints `edited #ID`.
   - `list` and `done ID` keep working.
3. **File format.** The file becomes version 2: each item stores `priority` and `due` (`null` when none). A version 1
   file must load as if every item had priority `normal` and no due date; the first command that saves writes it back
   as version 2. Commands that do not change anything (`list`, and any command that fails) must leave the file
   byte-for-byte untouched. Any other version is rejected as today (exit code 3, `error: unsupported file version N`).
4. **Listing.** Order: open items before done ones; then priority high, normal, low; then by due date, earliest first,
   items without a due date after those with one; then by id. Each line is
   `[ ] #ID (PRIORITY) TEXT` followed by ` due YYYY-MM-DD` when there is a due date, with `[x]` for done items, e.g.
   `[ ] #3 (high) Pay rent due 2026-01-05`.
5. **Errors.** An invalid priority, or a due date that is not a real calendar date in exactly `YYYY-MM-DD` form, makes
   `add`/`edit` exit with code 2 and an error message on stderr, without changing the file. An unknown id
   for `done`/`edit` exits with code 1 and `error: no item N`, as `done` does today.

Keep the existing tests passing (you may add new ones).
