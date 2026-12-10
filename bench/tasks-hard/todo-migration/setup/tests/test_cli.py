import io
import json
import os
import tempfile
import unittest

from todo.cli import main


def run(path, *argv):
    out, err = io.StringIO(), io.StringIO()
    code = main(["--file", path, *argv], out=out, err=err)
    return code, out.getvalue(), err.getvalue()


class TestCli(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.path = os.path.join(self.dir.name, "todo.json")

    def tearDown(self):
        self.dir.cleanup()

    def test_add_list_done(self):
        self.assertEqual(run(self.path, "add", "write report")[0], 0)
        run(self.path, "add", "call Ana")
        run(self.path, "done", "1")
        code, out, _ = run(self.path, "list")
        self.assertEqual(code, 0)
        lines = out.splitlines()
        self.assertTrue(lines[0].startswith("[ ] #2"))
        self.assertTrue(lines[1].startswith("[x] #1"))

    def test_unknown_id(self):
        code, _, err = run(self.path, "done", "9")
        self.assertEqual(code, 1)
        self.assertIn("no item 9", err)

    def test_future_version_rejected(self):
        with open(self.path, "w") as f:
            json.dump({"version": 99, "items": []}, f)
        self.assertEqual(run(self.path, "list")[0], 3)


if __name__ == "__main__":
    unittest.main()
