import tempfile
import unittest
from pathlib import Path
from check_file_lines import check


class FileLimitTests(unittest.TestCase):
    def test_inclusive_limit_and_override_and_exclusions(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / 'main/src/example.rs'
            source.parent.mkdir(parents=True)
            source.write_text('a\nb\n')
            generated = root / 'crates/foo/target/generated.rs'
            generated.parent.mkdir(parents=True)
            generated.write_text('a\n' * 10)
            self.assertEqual(check(root, 2, {}), [])
            source.write_text('a\nb\nc')
            self.assertEqual(check(root, 2, {}), [('main/src/example.rs', 3, 2)])
            self.assertEqual(check(root, 2, {'main/src/example.rs': 3}), [])


if __name__ == '__main__':
    unittest.main()
