"""What scripts/go-licenses.py puts into the file, without Go."""

import json
import runpy
import tempfile
import unittest
from pathlib import Path

SCRIPT = runpy.run_path(str(Path(__file__).with_name("go-licenses.py")))
Missing = SCRIPT["Missing"]


class GoLicenses(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.go = self.write("go/LICENSE", "Go's license\n")

    def write(self, name, text):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(text.encode("utf-8") if isinstance(text, str) else text)
        return path

    def package(self, module, folder=".", **more):
        """What `go list` says of a package in `folder` of a module."""
        root = self.root / module
        (root / folder).mkdir(parents=True, exist_ok=True)
        told = {"Path": f"example.com/{module}", "Version": "v1.2.3", "Dir": str(root), **more}
        return {"Dir": str(root / folder), "Module": told}

    def document(self, *packages):
        # Go writes one object after the other, each over several lines.
        listed = "\n".join(json.dumps(package, indent="\t") for package in packages) + "\n"
        return SCRIPT["document"]("1.27.5", self.go, SCRIPT["modules"](listed))

    def test_each_module_is_named_once_with_its_version_and_texts(self):
        self.write("one/LICENSE", "License one")
        self.write("one/PATENTS", "Patents one")
        self.write("two/COPYING.md", "License two")
        text = self.document(self.package("two"), self.package("one"), self.package("one", "inner"))
        self.assertEqual(text.count("example.com/one v1.2.3"), 1)
        order = ["Go 1.27.5", "Go's license", "example.com/one v1.2.3", "License one", "Patents one",
                 "example.com/two v1.2.3", "License two"]
        self.assertEqual(sorted(order, key=text.index), order)

    def test_a_part_from_elsewhere_keeps_its_license_when_it_is_used(self):
        self.write("one/LICENSE", "License one")
        self.write("one/third/LICENSE.txt", "License of the third")
        self.write("one/unused/LICENSE", "License of what the program leaves out")
        text = self.document(self.package("one", "third/deeper"))
        self.assertIn("third/LICENSE.txt:\n\nLicense of the third", text)
        self.assertNotIn("leaves out", text)

    def test_a_module_without_a_license_stops_the_build(self):
        self.write("one/NOTICE", "Only a notice")
        self.write("one/license.go", "package one")
        self.write("one/third/LICENSE", "Not the module's")
        with self.assertRaisesRegex(Missing, "example.com/one v1.2.3 has no license"):
            self.document(self.package("one", "third"))

    def test_go_and_the_helper_itself_are_no_modules(self):
        text = self.document({"Dir": str(self.root / "go/src/net")}, self.package("tailnet", Main=True))
        self.assertNotIn("example.com", text)

    def test_a_fork_in_place_of_a_module_brings_its_own_license(self):
        self.write("one/LICENSE", "License of the original")
        self.write("fork/LICENSE", "License of the fork")
        fork = self.root / "fork"
        package = self.package("one", Replace={"Path": "example.com/fork", "Version": "v9.0.0", "Dir": str(fork)})
        package["Dir"] = str(fork)
        text = self.document(package)
        self.assertIn("example.com/one v9.0.0", text)
        self.assertIn("License of the fork", text)
        self.assertNotIn("original", text)

    def test_a_license_that_is_not_utf_8_is_read_as_windows_wrote_it(self):
        self.write("one/LICENSE", b"Copyright \xa9 One")
        self.assertIn("Copyright © One", self.document(self.package("one")))


if __name__ == "__main__":
    unittest.main()
