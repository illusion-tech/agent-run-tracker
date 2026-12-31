"""Exercise cache isolation without contacting GitHub or compiling Rust."""

from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from cli_cache import restore, stage


class DependencyCache(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        self.build = root / "build"
        self.cache = root / "cache"
        self.dest = root / "target/debug/build"
        for name in ("rusqlite", "agent-run-tracker", "agent-run-registry", "unknown"):
            crate = self.build / name
            crate.mkdir(parents=True)
            (crate / "artifact").write_bytes(b"build")
        stage(self.build, self.cache)
        self.staged = self.cache / "build"

    def test_restore_only_dependencies(self):
        restore(self.dest, self.cache)
        self.assertEqual(list(self.dest.iterdir()), [self.dest / "rusqlite"])
        self.assertEqual((self.dest / "rusqlite/artifact").read_bytes(), b"build")

    def test_corrupt_file_never_reaches_cargo(self):
        (self.staged / "rusqlite/artifact").write_bytes(b"other")
        with self.assertRaises(ValueError):
            restore(self.dest, self.cache)
        self.assertFalse(self.dest.exists())

    def test_unexpected_package_never_reaches_cargo(self):
        (self.staged / "agent-run-tracker").mkdir()
        with self.assertRaises(ValueError):
            restore(self.dest, self.cache)
        self.assertFalse(self.dest.exists())

    def test_link_never_reaches_cargo(self):
        artifact = self.staged / "rusqlite/artifact"
        artifact.unlink()
        artifact.symlink_to(self.build / "rusqlite/artifact")
        with self.assertRaises(ValueError):
            restore(self.dest, self.cache)
        self.assertFalse(self.dest.exists())


if __name__ == "__main__":
    unittest.main()
