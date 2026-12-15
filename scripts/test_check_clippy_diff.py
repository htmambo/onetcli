#!/usr/bin/env python3
"""check_clippy_diff.py 的 JSON fixture 自测。

不依赖 cargo/git，直接构造合成 clippy JSON 与临时基线文件，
验证基线解析、基线写入与差异比对语义。可用两种方式运行：

    python3 scripts/test_check_clippy_diff.py   # 独立运行
    pytest scripts/test_check_clippy_diff.py    # pytest 运行
"""

from __future__ import annotations

import importlib.util
import json
import sys
import tempfile
import unittest
from unittest.mock import patch
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "check_clippy_diff.py"
_spec = importlib.util.spec_from_file_location("check_clippy_diff", SCRIPT)
ccd = importlib.util.module_from_spec(_spec)
sys.modules.setdefault("check_clippy_diff", ccd)
_spec.loader.exec_module(ccd)


def make_message(
    level: str,
    file_name: str,
    line: int,
    code: str | None,
    rendered: str = "warning text",
) -> dict:
    """构造一条合成 clippy compiler-message。"""
    return {
        "reason": "compiler-message",
        "message": {
            "level": level,
            "rendered": rendered,
            "message": rendered,
            "spans": [{"is_primary": True, "file_name": file_name, "line_start": line}],
            "code": {"code": code} if code else None,
        },
    }


def write_json(path: Path, messages: list[dict]) -> Path:
    path.write_text("\n".join(json.dumps(m) for m in messages) + "\n", encoding="utf-8")
    return path


class BaselineParsingTests(unittest.TestCase):
    """基线文件解析：三段格式有效，旧两段格式不再豁免。"""

    def test_load_baseline_accepts_three_segment_lines(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            baseline = Path(td) / "baseline.txt"
            baseline.write_text(
                "# 注释行\n"
                "main/src/foo.rs:needless_borrow:42\n"
                "crates/x/src/lib.rs:too_many_arguments:100\n",
                encoding="utf-8",
            )
            ccd.BASELINE_FILE = baseline
            self.assertEqual(
                ccd.load_baseline(),
                {
                    ("main/src/foo.rs", "needless_borrow", 42),
                    ("crates/x/src/lib.rs", "too_many_arguments", 100),
                },
            )

    def test_load_baseline_ignores_legacy_two_segment_lines(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            baseline = Path(td) / "baseline.txt"
            baseline.write_text(
                "# 旧格式整类豁免会让同文件新告警漏门，必须忽略\n"
                "legacy.rs:some_lint\n"
                "bad.rs:code:not_a_number\n",
                encoding="utf-8",
            )
            ccd.BASELINE_FILE = baseline
            self.assertEqual(ccd.load_baseline(), set())


class GatePathTests(unittest.TestCase):
    """只有 main/ 与 crates/ 参与门禁。"""

    def test_gated_prefixes(self) -> None:
        self.assertTrue(ccd.is_gated_path("main/src/main.rs"))
        self.assertTrue(ccd.is_gated_path("crates/db/src/lib.rs"))
        self.assertFalse(ccd.is_gated_path("vendor/foo.rs"))
        self.assertFalse(ccd.is_gated_path("docs/x.md"))

    def test_untracked_rust_sources_are_checked_before_staging(self) -> None:
        with tempfile.TemporaryDirectory() as td, patch.object(ccd, "ROOT", Path(td)):
            path = Path("crates/example/src/new file.rs")
            (ccd.ROOT / path).parent.mkdir(parents=True)
            (ccd.ROOT / path).write_text("fn example() {\n    todo!()\n}", encoding="utf-8")
            with patch.object(ccd.subprocess, "run") as run:
                run.side_effect = [
                    ccd.subprocess.CompletedProcess([], 0, stdout=""),
                    ccd.subprocess.CompletedProcess([], 0, stdout=f"{path}\0"),
                ]
                self.assertEqual({1, 2, 3}, ccd.changed_lines("HEAD").get(str(path)))


class WriteBaselineTests(unittest.TestCase):
    """基线写入：三段格式、跳过门禁外文件与无 code 的诊断。"""

    def test_write_baseline_produces_three_segment_lines(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            td_path = Path(td)
            json_path = write_json(
                td_path / "clippy.json",
                [
                    make_message("warning", "crates/db/src/lib.rs", 10, "needless_borrow"),
                    make_message("warning", "main/src/main.rs", 7, "uninlined_format_args"),
                    # 门禁外文件不应进入基线
                    make_message("warning", "vendor/foo.rs", 5, "some_lint"),
                    # 无 lint code 的诊断无法稳定豁免，不应进入基线
                    make_message("error", "crates/sftp/src/lib.rs", 3, None),
                ],
            )
            ccd.BASELINE_FILE = td_path / "baseline.txt"
            self.assertEqual(ccd.write_baseline(json_path), 0)
            content = ccd.BASELINE_FILE.read_text(encoding="utf-8")
            self.assertIn("crates/db/src/lib.rs:needless_borrow:10", content)
            self.assertIn("main/src/main.rs:uninlined_format_args:7", content)
            self.assertNotIn("vendor", content)
            self.assertNotIn("sftp", content)

            # 写出的基线必须能被解析并命中自身
            baseline = ccd.load_baseline()
            self.assertIn(("crates/db/src/lib.rs", "needless_borrow", 10), baseline)


class CheckSemanticsTests(unittest.TestCase):
    """差异比对语义：命中基线的告警豁免，改动行上的新告警上报。"""

    def _collect_violations(
        self,
        json_path: Path,
        baseline: set[tuple[str, str, int]],
        touched: dict[str, set[int]],
        ignored: set[str] = frozenset(),
    ) -> list[tuple]:
        violations = []
        for level, message, file_name, line_start in ccd.iter_clippy_messages(json_path):
            rel = Path(file_name).as_posix()
            if rel.startswith("./"):
                rel = rel[2:]
            if not ccd.is_gated_path(rel):
                continue
            lines = touched.get(rel)
            if not lines or line_start not in lines:
                continue
            code = message.get("code") or {}
            code_text = code.get("code") if isinstance(code, dict) else None
            if code_text and code_text in ignored:
                continue
            if code_text and (rel, code_text, line_start) in baseline:
                continue
            violations.append((level, rel, line_start, code_text))
        return violations

    def test_new_warning_on_changed_line_is_reported(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            json_path = write_json(
                Path(td) / "clippy.json",
                [make_message("warning", "crates/db/src/lib.rs", 10, "needless_borrow")],
            )
            # 基线只豁免第 42 行，第 10 行的新告警必须上报
            violations = self._collect_violations(
                json_path,
                baseline={("crates/db/src/lib.rs", "needless_borrow", 42)},
                touched={"crates/db/src/lib.rs": {10, 11, 12}},
            )
            self.assertEqual(violations, [("warning", "crates/db/src/lib.rs", 10, "needless_borrow")])

    def test_baselined_warning_is_exempt(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            json_path = write_json(
                Path(td) / "clippy.json",
                [make_message("warning", "crates/db/src/lib.rs", 10, "needless_borrow")],
            )
            violations = self._collect_violations(
                json_path,
                baseline={("crates/db/src/lib.rs", "needless_borrow", 10)},
                touched={"crates/db/src/lib.rs": {10}},
            )
            self.assertEqual(violations, [])

    def test_warning_off_changed_lines_is_ignored(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            json_path = write_json(
                Path(td) / "clippy.json",
                [make_message("warning", "crates/db/src/lib.rs", 999, "needless_borrow")],
            )
            violations = self._collect_violations(
                json_path,
                baseline=set(),
                touched={"crates/db/src/lib.rs": {10}},
            )
            self.assertEqual(violations, [])

    def test_non_gated_file_is_ignored(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            json_path = write_json(
                Path(td) / "clippy.json",
                [make_message("warning", "vendor/foo.rs", 10, "some_lint")],
            )
            violations = self._collect_violations(
                json_path,
                baseline=set(),
                touched={"vendor/foo.rs": {10}},
            )
            self.assertEqual(violations, [])

    def test_warning_on_ignored_code_is_exempt(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            json_path = write_json(
                Path(td) / "clippy.json",
                [make_message("warning", "crates/db/src/lib.rs", 10, "clippy::expect_used")],
            )
            violations = self._collect_violations(
                json_path,
                baseline=set(),
                touched={"crates/db/src/lib.rs": {10}},
                ignored={"clippy::expect_used"},
            )
            self.assertEqual(violations, [])


if __name__ == "__main__":
    unittest.main(verbosity=2)
